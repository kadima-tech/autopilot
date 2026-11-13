import assert from "node:assert/strict";
import test from "node:test";
import { CommandService } from "./commands";
import { EventStore } from "./store";
import { mapRun } from "./views";
import { loadUsageReport } from "./usage";
import { openMemoryDb } from "../db/testing";
import type { Db } from "../db";

async function seed(db: Db): Promise<void> {
  await db.rows(`insert into projects (id, name, slug) values ('p1','One','one'), ('p2','Two','two')`);
  await db.rows(
    `insert into workstreams (id, project_id, title, branch) values
       ('ws1','p1','Add search','a'), ('ws2','p1','Fix login','b'), ('ws3','p2','Other','c')`,
  );
  await db.rows(
    `insert into tasks (id, workstream_id, title) values
       ('t1','ws1','Add search'), ('t2','ws1','Reply to review'), ('t3','ws2','Fix login'), ('t4','ws3','Other')`,
  );
}

test("usage reports sum only measured values and stay scoped to the project", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seed(db);
  await db.rows(
    `insert into runs
       (id, task_id, workstream_id, adapter, model, status, started_at, finished_at,
        input_tokens, output_tokens, cost_usd, duration_ms, usage_source, usage_detail, usage_recorded_at)
     values
       ('r1','t1','ws1','claude','claude/opus','completed','2026-01-01T10:00:00Z','2026-01-01T10:00:02Z',
        100, 40, 0.25, 2000, 'harness', null, '2026-01-01T10:00:02Z'),
       ('r2','t2','ws1','scripted',null,'completed','2026-01-01T10:01:00Z','2026-01-01T10:01:05Z',
        null, null, null, 5000, 'platform',
        'This harness did not report token usage or cost for this run.', '2026-01-01T10:01:05Z'),
       ('r3','t3','ws2','codex','codex/gpt','failed','2026-01-01T11:00:00Z','2026-01-01T11:00:03Z',
        50, 10, null, 3000, 'harness', 'Cost is not reported by this harness.', '2026-01-01T11:00:03Z'),
       ('r4','t4','ws3','claude','claude/opal','completed','2026-01-01T12:00:00Z','2026-01-01T12:00:01Z',
        999, 999, 9.99, 1000, 'harness', null, '2026-01-01T12:00:01Z')`,
  );

  const p1 = await loadUsageReport(db, { projectId: "p1" });
  assert.equal(p1.totals.runs, 3);
  assert.equal(p1.totals.inputTokens, 150);
  assert.equal(p1.totals.outputTokens, 50);
  assert.equal(p1.totals.costUsd, 0.25);
  assert.equal(p1.totals.durationMs, 10_000);
  assert.equal(p1.totals.measuredRuns, 2);
  assert.equal(p1.totals.unavailableRuns, 1, "the scripted run reports no meters");
  assert.equal(p1.runs.length, 3);
  assert.equal(p1.byTask.length, 3);
  assert.equal(p1.byTask[0]!.taskId, "t1", "the biggest measured task sorts first");
  assert.equal(p1.byHarness.length, 3);
  assert.equal(
    p1.byHarness.find((row) => row.harness === "scripted")?.unavailableRuns,
    1,
  );
  assert.equal(p1.updatedAt, "2026-01-01T11:00:03.000Z");

  const all = await loadUsageReport(db);
  assert.equal(all.totals.runs, 4);
  assert.equal(all.totals.inputTokens, 1149);
  assert.equal(all.totals.costUsd, 10.24);

  const since = await loadUsageReport(db, {
    projectId: "p1",
    since: new Date("2026-01-01T10:30:00Z"),
  });
  assert.equal(since.totals.runs, 1);
  assert.equal(since.totals.inputTokens, 50);

  const empty = await loadUsageReport(db, { projectId: "p2", since: new Date("2030-01-01T00:00:00Z") });
  assert.equal(empty.totals.runs, 0);
  assert.equal(empty.totals.inputTokens, null, "an empty report never fabricates zero");
  assert.equal(empty.totals.costUsd, null);
  assert.equal(empty.updatedAt, null);
});

test("a run recorded without harness meters says so instead of showing zero", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seed(db);
  await db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status, started_at)
     values ('r1','t1','ws1','grok','running', now() - interval '2 seconds')`,
  );
  await db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status, started_at)
     values ('r2','t3','ws2','claude','running', now() - interval '1 second')`,
  );

  const commands = new CommandService(db, new EventStore(db), {} as any, {} as any);
  await commands.completeRun(
    "r1",
    "completed",
    "Done",
    undefined,
    { inputTokens: 120, outputTokens: 30, costUsd: 0.5, durationMs: 4_000 },
  );
  await commands.completeRun("r2", "failed", "Stopped", "boom", null);

  const recorded = await db.one<Record<string, any>>(`select * from runs where id = 'r1'`);
  assert.equal(Number(recorded?.input_tokens), 120);
  assert.equal(Number(recorded?.output_tokens), 30);
  assert.equal(Number(recorded?.cost_usd), 0.5);
  assert.equal(Number(recorded?.duration_ms), 4000);
  assert.equal(recorded?.usage_source, "harness");
  assert.ok(recorded?.usage_recorded_at);
  const usage = mapRun(recorded!).usage;
  assert.equal(usage?.source, "harness");
  assert.equal(usage?.costUsd, 0.5);
  assert.equal(usage?.durationMs, 4000);
  assert.equal(usage?.detail, null);

  const unmeasured = await db.one<Record<string, any>>(`select * from runs where id = 'r2'`);
  assert.equal(unmeasured?.input_tokens, null);
  assert.equal(unmeasured?.cost_usd, null);
  assert.equal(unmeasured?.usage_source, "platform");
  assert.ok(Number(unmeasured?.duration_ms) >= 0);
  assert.match(String(unmeasured?.usage_detail), /did not report token usage or cost/);
  const unmeasuredView = mapRun(unmeasured!).usage;
  assert.equal(unmeasuredView?.inputTokens, null);
  assert.equal(unmeasuredView?.source, "platform");
  assert.equal(unmeasuredView?.detail, "This harness did not report token usage or cost for this run.");

  const report = await loadUsageReport(db, { projectId: "p1" });
  assert.equal(report.totals.runs, 2);
  assert.equal(report.totals.inputTokens, 120);
  assert.equal(report.totals.unavailableRuns, 1);
  assert.equal(
    report.runs.find((run) => run.runId === "r2")?.inputTokens,
    null,
    "a missing count is null, never zero",
  );
});

test("a run predating usage tracking is not presented as measured", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seed(db);
  await db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status, started_at, finished_at)
     values ('legacy','t1','ws1','claude','completed','2026-01-01T10:00:00Z','2026-01-01T10:00:03Z')`,
  );
  const run = await db.one<Record<string, any>>(`select * from runs where id = 'legacy'`);
  assert.equal(mapRun(run!).usage, null);

  const report = await loadUsageReport(db, { projectId: "p1" });
  assert.equal(report.totals.runs, 1);
  assert.equal(report.totals.measuredRuns, 0);
  assert.equal(report.totals.unavailableRuns, 1);
  assert.equal(report.totals.durationMs, 3000, "duration is derivable from the run's timestamps");
  assert.equal(report.runs[0]!.source, "platform");
});
