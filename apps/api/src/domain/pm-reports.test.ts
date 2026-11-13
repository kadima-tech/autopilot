import assert from "node:assert/strict";
import test from "node:test";
import type { EventInput } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { CommandService } from "./commands";
import { PlanningService } from "./planning";
import { PmReporter } from "./pm-reports";
import { EventStore } from "./store";

async function fixture() {
  const db = await openMemoryDb();
  await db.rows(`insert into projects(id,name,slug) values ('p1','Checkout','checkout')`);
  await db.rows(
    `insert into workstreams (id, project_id, title, branch) values
       ('ws1','p1','Checkout flow','agent/checkout'),
       ('ws2','p1','Docs pass','agent/docs')`,
  );
  const store = new EventStore(db);
  const planning = () =>
    new PlanningService(db, store, new CommandService(db, store, {} as any, {} as any), "/tmp/autopilot-pm-report-tests", "http://localhost");
  const reports = async () =>
    db.rows<any>(
      `select e.seq, e.chat_id, e.type, e.payload from events e
        where e.chat_surface='planning' and e.type='pm.report' order by e.seq`,
    );
  // One PGlite client cannot interleave transactions, so each append waits for
  // the reports it triggered before the test writes again.
  const reporters: PmReporter[] = [];
  const reporter = () => {
    const created = new PmReporter(db, store);
    reporters.push(created);
    return created;
  };
  const append = async (workstreamId: string, ...events: EventInput[]) => {
    const stored = await store.append(workstreamId, events, "worker");
    await Promise.all(reporters.map((item) => item.idle()));
    return stored;
  };
  return { db, store, planning, reports, reporter, append, close: () => db.close() };
}

test("worker outcomes become one report each in the project's PM conversation", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const reporter = f.reporter();
  reporter.start();
  t.after(() => reporter.stop());

  await f.append(
    "ws1",
    { type: "run.queued", payload: { runId: "r1", taskId: "task1", attempt: 1, adapter: "codex", model: "default" } },
    { type: "run.failed", payload: { runId: "r1", error: "tests failed" } },
  );
  await f.append("ws2", { type: "run.completed", payload: { runId: "r2", summary: "", images: [] } });
  await f.append("ws1", {
    type: "approval.requested",
    payload: { approvalId: "a1", runId: "r3", action: "push", title: "Push to main", detail: "", severity: "normal", scope: {} },
  });
  await f.append("ws1", { type: "agent.message", payload: { runId: "r1", text: "noise", final: false } });
  await reporter.idle();

  const rows = await f.reports();
  assert.equal(rows.length, 3);
  const [failed, completed, approval] = rows.map((row) => row.payload);
  assert.equal(failed.kind, "failed");
  assert.equal(failed.disposition, "decision_required");
  assert.equal(completed.kind, "completed");
  assert.equal(completed.terse, true, "a run with no change reports tersely");
  assert.equal(completed.disposition, "informational");
  assert.equal(approval.kind, "needs_decision");

  const conversations = await f.db.rows<any>(`select id,kind from planning_conversations where project_id='p1'`);
  assert.equal(conversations.length, 1, "a missing PM thread is opened once");
  assert.equal(conversations[0].kind, "pm");
  assert.ok(rows.every((row) => row.chat_id === conversations[0].id));

  // The existing notification surface carries the same decision events.
  const attentions = await f.db.rows<any>(`select dedupe_key from attention_items order by dedupe_key`);
  assert.deepEqual(
    attentions.map((row) => row.dedupe_key).sort(),
    [approval.attentionKey, failed.attentionKey].sort(),
  );
});

test("the same event never produces a second report: replay, a second outcome of the run, or a restart", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const reporter = f.reporter();
  reporter.start();

  const [stalled] = await f.append("ws1", { type: "run.stalled", payload: { runId: "r1", reason: "lease expired" } });
  await f.append("ws1", { type: "run.failed", payload: { runId: "r1", error: "the platform restarted" } });
  await reporter.idle();
  assert.equal((await reporter.report(stalled!)).reported, false);
  reporter.stop();

  const restarted = f.reporter();
  assert.equal((await restarted.report(stalled!)).reported, false);
  assert.equal(await restarted.catchUp(), 0);

  const rows = await f.reports();
  assert.equal(rows.length, 1);
  assert.equal(rows[0].payload.kind, "blocked");
});

test("reports survive a reload and render as report widgets", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const reporter = f.reporter();
  reporter.start();
  await f.append("ws1", {
    type: "run.completed",
    payload: { runId: "r1", summary: "Shipped the step.", diffstat: { files: 2, additions: 10, deletions: 1 }, images: [] },
  });
  await reporter.idle();
  reporter.stop();

  const [row] = await f.reports();
  const reloaded = f.planning();
  const detail = await reloaded.detail(row.chat_id);
  assert.ok(detail.events.some((event) => event.type === "pm.report"));
  const chat = await reloaded.chatEntries({ surface: "planning", id: row.chat_id });
  const widgets = chat.entries.filter((entry) => entry.widget?.type === "pm.report");
  assert.equal(widgets.length, 1);
  const report = (widgets[0]!.widget!.data as any).report;
  assert.equal(report.terse, false);
  assert.match(report.happened, /2 files changed/);
  assert.deepEqual(report.escalated.map((step: any) => step.operation), ["review_change", "merge"]);

  const context = await reloaded.context("p1");
  assert.ok(context.recentPlanning.some((event) => event.type === "pm.report"), "the PM reads its own reports");
});

test("events written while the reporter was down are reported on catch-up, history before install is not", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.append("ws1", { type: "run.failed", payload: { runId: "old", error: "before reports existed" } });

  const first = f.reporter();
  assert.equal(await first.catchUp(), 0, "a fresh install starts at the end of the log");

  await f.append("ws1", { type: "run.failed", payload: { runId: "missed", error: "while the API was down" } });
  const second = f.reporter();
  assert.equal(await second.catchUp(), 1);
  assert.equal(await second.catchUp(), 0);

  const rows = await f.reports();
  assert.deepEqual(rows.map((row) => row.payload.runId), ["missed"]);
});

test("reporting stays inside the escalation boundary: it changes no work, approval or project state", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const reporter = f.reporter();
  reporter.start();
  t.after(() => reporter.stop());

  const state = () =>
    f.db.one<any>(
      `select (select count(*)::int from runs) as runs,
              (select count(*)::int from project_tasks) as tasks,
              (select count(*)::int from planning_actions) as actions,
              (select count(*)::int from approvals) as approvals,
              (select string_agg(id||':'||status||':'||archived, ',' order by id) from workstreams) as workstreams,
              (select count(*)::int from events where workstream_id is not null) as worker_events`,
    );
  await f.append("ws1", {
    type: "approval.requested",
    payload: { approvalId: "a1", runId: "r1", action: "deploy", title: "Deploy", detail: "", severity: "urgent", scope: {} },
  });
  await f.append("ws2", { type: "run.failed", payload: { runId: "r2", error: "x" } });
  const before = await state();
  await f.append("ws1", { type: "run.completed", payload: { runId: "r3", summary: "", diffstat: { files: 1, additions: 1, deletions: 0 }, images: [] } });
  await reporter.idle();
  const after = await state();
  assert.equal(after.runs, before.runs);
  assert.equal(after.tasks, before.tasks);
  assert.equal(after.actions, before.actions, "a report never files a proposal");
  assert.equal(after.approvals, before.approvals);
  assert.equal(after.worker_events, before.worker_events + 1, "only the worker's own event was added");

  for (const row of await f.reports()) {
    const report = row.payload;
    for (const step of report.escalated) {
      assert.ok(!["report", "file_note", "update_plan", "propose_follow_up"].includes(step.operation));
    }
    assert.equal(report.disposition === "decision_required", report.userAction !== null);
  }
});
