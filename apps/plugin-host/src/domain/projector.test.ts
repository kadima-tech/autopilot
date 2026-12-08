import assert from "node:assert/strict";
import test from "node:test";
import type { StoredEvent } from "@autopilot/contracts";
import { parseCommand, parseEvent } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { EventStore } from "./store";
import { PAUSE_ATTENTION_DETAIL, project } from "./projector";

function event(seq: number, type: string, payload: Record<string, unknown> = {}): StoredEvent {
  return {
    seq,
    workstreamId: "ws_test",
    runId: null,
    type,
    payload,
    actorId: "test",
    createdAt: "2026-11-08T10:00:00.000Z",
  };
}

const queued = event(1, "run.queued", {
  runId: "run_test",
  taskId: "task_test",
  attempt: 1,
  adapter: "scripted",
  model: "scripted/deterministic",
});

test("an imported workstream keeps its source status until Autopilot runs on it", () => {
  const imported = event(1, "workstream.imported", {
    source: "conductor",
    workspaceId: "warsaw-v2",
    workspaceName: "warsaw-v2",
    branch: "scroll-to-bottom-btn",
    baseBranch: "main",
    state: "ready",
    status: "backlog",
    stats: { filesChanged: 0, additions: 0, deletions: 0 },
  });

  // No run is waiting, so the workstream must not claim to be queued.
  assert.equal(project([imported]).status, "backlog");
  assert.equal(project([imported]).stats.filesChanged, 0);

  const inReview = event(2, "workstream.imported", {
    source: "conductor",
    workspaceId: "warsaw-v2",
    workspaceName: "warsaw-v2",
    branch: "scroll-to-bottom-btn",
    baseBranch: "main",
    state: "ready",
    status: "ready_for_review",
    stats: { filesChanged: 3, additions: 12, deletions: 4 },
  });
  assert.equal(project([inReview]).status, "ready_for_review");
  assert.equal(project([inReview]).stats.filesChanged, 3);
  assert.equal(project([inReview]).stats.additions, 12);

  // A run on the adopted branch takes over the state as usual.
  assert.equal(project([imported, queued]).status, "queued");
});

test("an imported branch with work is running, including legacy in_progress events", () => {
  const imported = event(1, "workstream.imported", {
    source: "conductor",
    workspaceId: "warsaw-v2",
    workspaceName: "warsaw-v2",
    branch: "scroll-to-bottom-btn",
    baseBranch: "main",
    state: "ready",
    status: "running",
    stats: { filesChanged: 2, additions: 10, deletions: 1 },
  });
  assert.equal(project([imported]).status, "running");

  // Import events written before "running" absorbed "in_progress" still replay
  // as a live state instead of losing the workstream's status.
  const legacy = {
    ...imported,
    payload: { ...imported.payload, status: "in_progress" },
  };
  assert.equal(project([legacy]).status, "running");
});

test("the imported event is part of the contract", () => {
  const parsed = parseEvent({
    type: "workstream.imported",
    payload: {
      source: "conductor",
      workspaceId: "warsaw-v2",
      branch: "scroll-to-bottom-btn",
      baseBranch: "main",
    },
  });
  assert.equal(parsed.type, "workstream.imported");
  assert.deepEqual(parsed.payload, {
    source: "conductor",
    workspaceId: "warsaw-v2",
    workspaceName: "",
    branch: "scroll-to-bottom-btn",
    baseBranch: "main",
    state: "",
  });
});

test("imported chat events do not need an Autopilot run", () => {
  // Conductor history predates any run here. The timeline renders these like
  // any other user/assistant message, so the contract must allow them without
  // inventing a run id.
  const user = parseEvent({
    type: "user.message",
    payload: { text: "Fix the bug" },
  });
  const agent = parseEvent({
    type: "agent.message",
    payload: { text: "Fixed it." },
  });

  assert.deepEqual(user.payload, { text: "Fix the bug", attachments: [] });
  assert.deepEqual(agent.payload, { text: "Fixed it.", final: false });
});

test("archive events toggle the projected archived flag", () => {
  const archived = project([queued, event(2, "workstream.archived", { reason: "done with it" })]);
  assert.equal(archived.archived, true);
  assert.equal(archived.archivedChanged, true);
  // Archiving is visibility only: the run state is untouched.
  assert.equal(archived.status, "queued");

  const restored = project([
    queued,
    event(2, "workstream.archived", { reason: "done with it" }),
    event(3, "workstream.unarchived", { reason: "need it again" }),
  ]);
  assert.equal(restored.archived, false);
});

test("a workstream is not archived by default", () => {
  const projection = project([queued]);
  assert.equal(projection.archived, false);
  // No archive decision in the log: a rebuild must leave the stored flag alone.
  assert.equal(projection.archivedChanged, false);
});

test("a failed run parks the workstream in needs_action", () => {
  const projection = project([
    queued,
    event(2, "run.failed", { runId: "run_test", error: "the agent crashed" }),
  ]);

  assert.equal(projection.status, "needs_action");
  assert.equal(projection.attentions.length, 1);
  assert.equal(projection.attentions[0]?.kind, "failure");
  assert.equal(projection.attentions[0]?.runId, "run_test");
});

test("a newer run clears a failure from an earlier, different task", () => {
  const projection = project([
    queued,
    event(2, "run.failed", { runId: "run_test", error: "the agent crashed" }),
    // A follow-up message starts a new task rather than retrying the failed
    // one; that is still an action, so the old failure is no longer current.
    event(3, "run.queued", {
      runId: "run_followup",
      taskId: "task_followup",
      attempt: 1,
      adapter: "scripted",
      model: "scripted/deterministic",
    }),
  ]);

  assert.equal(projection.attentions.length, 0);
  assert.equal(projection.status, "queued");
});

test("a retry of the failed task clears the failure attention", () => {
  const projection = project([
    queued,
    event(2, "run.failed", { runId: "run_test", error: "the agent crashed" }),
    event(3, "attention.resolved", { dedupeKey: "run-failed:run_test", by: "user" }),
    event(4, "run.queued", {
      runId: "run_retry",
      taskId: "task_test",
      attempt: 2,
      adapter: "scripted",
      model: "scripted/deterministic",
    }),
  ]);

  assert.equal(projection.attentions.length, 0);
  assert.equal(projection.status, "queued");
});

test("an approval event keeps the run it gates after parsing", () => {
  const parsed = parseEvent({
    type: "approval.requested",
    payload: {
      approvalId: "apv_test",
      runId: "run_test",
      action: "execute",
      title: "Approve execution: risky task",
    },
  });
  assert.equal((parsed.payload as Record<string, unknown>).runId, "run_test");
});

test("a tool approval waits while its run is live and goes away when the run ends", () => {
  const started = event(2, "run.started", { runId: "run_test" });
  const asked = event(3, "approval.requested", {
    approvalId: "apv_tool",
    runId: "run_test",
    action: "tool",
    title: "Run `pnpm install`",
    detail: "pnpm install",
    severity: "normal",
    scope: { tool: "Bash", rule: "bash:pnpm install" },
  });

  const waiting = project([queued, started, asked]);
  assert.equal(waiting.status, "needs_action");
  assert.equal(waiting.attentions[0]?.approvalId, "apv_tool");

  const failed = project([queued, started, asked, event(4, "run.failed", { runId: "run_test", error: "boom" })]);
  assert.equal(failed.attentions.some((item) => item.approvalId === "apv_tool"), false);
});

test("resolving an approval returns the workstream to its run state", () => {
  const approvalRequested = event(2, "approval.requested", {
    approvalId: "apv_test",
    runId: "run_test",
    action: "execute",
    title: "Approve execution: risky task",
    detail: "",
    severity: "normal",
    scope: {},
  });

  const pending = project([queued, approvalRequested]);
  assert.equal(pending.status, "needs_action");
  assert.equal(pending.attentions.length, 1);
  assert.equal(pending.attentions[0]?.kind, "approval");
  assert.equal(pending.attentions[0]?.runId, "run_test");

  const approved = project([
    queued,
    approvalRequested,
    event(3, "approval.resolved", { approvalId: "apv_test", decision: "approved" }),
    event(4, "run.queued", {
      runId: "run_test",
      taskId: "task_test",
      attempt: 1,
      adapter: "scripted",
      model: "scripted/deterministic",
    }),
  ]);
  assert.equal(approved.attentions.length, 0);
  assert.equal(approved.status, "queued");
});

test("a queued follow-up is the actual state after an earlier completed run", () => {
  const projection = project([
    queued,
    event(2, "run.completed", {
      runId: "run_test",
      summary: "done",
      diffstat: { files: 1, additions: 2, deletions: 0 },
    }),
    event(3, "run.queued", {
      runId: "run_followup",
      taskId: "task_followup",
      attempt: 1,
      adapter: "scripted",
      model: "scripted/deterministic",
    }),
  ]);

  assert.equal(projection.status, "queued");
});

test("archive commands and events are part of the contract", () => {
  assert.deepEqual(parseCommand({ type: "workstream.archive", payload: { workstreamId: "ws_1" } }), {
    type: "workstream.archive",
    payload: { workstreamId: "ws_1" },
  });
  assert.deepEqual(parseCommand({ type: "workstream.unarchive", payload: { workstreamId: "ws_1" } }), {
    type: "workstream.unarchive",
    payload: { workstreamId: "ws_1" },
  });
  assert.deepEqual(parseEvent({ type: "workstream.archived", payload: {} }), {
    type: "workstream.archived",
    payload: {},
  });
  assert.deepEqual(parseCommand({ type: "project.syncConductor", payload: {} }), {
    type: "project.syncConductor",
    payload: {},
  });
});

test("a projection refresh reads only the events it can project", async () => {
  const sql: string[] = [];
  const db = {
    rows: async (statement: string) => {
      sql.push(statement);
      return [];
    },
    one: async () => null,
    exec: async () => {},
    tx: async (fn: (tx: unknown) => Promise<unknown>) => fn(db),
    close: async () => {},
  };
  const { refreshWorkstream } = await import("./projector");

  await refreshWorkstream(db as never, "ws_test");

  const query = sql.find((statement) => /from events/.test(statement)) ?? "";
  assert.match(query, /type not in/);
  assert.match(query, /agent\.message/);
  assert.match(query, /tool\.call/);
  assert.match(query, /run\.progress/);
  assert.match(query, /payload->>'step'/);
});

test("a run paused on a usage limit needs the user only when nothing will continue it", () => {
  const paused = (autoContinue: boolean) =>
    event(2, "run.paused", { runId: "run_test", reason: "Paused on the 5-hour limit.", limit: "5-hour limit", autoContinue });
  const waiting = project([queued, paused(true)]);
  assert.equal(waiting.attentions.length, 0);
  assert.equal(waiting.status, "queued");

  const manual = project([queued, paused(false)]);
  assert.equal(manual.status, "needs_action");
  assert.equal(manual.attentions[0]!.action, "retry");
  assert.equal(manual.attentions[0]!.title, "Run paused on the 5-hour limit");
  // The pause's own line states the limit, reset and next step; the attention does not repeat it.
  assert.equal(manual.attentions[0]!.detail, PAUSE_ATTENTION_DETAIL);
  assert.doesNotMatch(manual.attentions[0]!.detail, /5-hour/);

  // Once continued, the paused run no longer holds the workstream back.
  const next = event(4, "run.queued", { runId: "run_2", taskId: "task_test", attempt: 2, adapter: "scripted", model: "m" });
  const done = project([
    queued,
    paused(true),
    event(3, "run.continued", { runId: "run_test", nextRunId: "run_2", automatic: true }),
    next,
    event(5, "run.completed", { runId: "run_2" }),
  ]);
  assert.equal(done.status, "ready_to_merge");
});

const runQueued = (seq: number, runId: string) =>
  event(seq, "run.queued", { runId, taskId: `task_${runId}`, attempt: 1, adapter: "claude", model: "m" });
const pausedRun = [
  runQueued(1, "run_old"),
  event(2, "run.started", { runId: "run_old" }),
  event(3, "run.paused", { runId: "run_old", reason: "Paused on the 5-hour limit.", autoContinue: false }),
];

test("a pause alone keeps the workstream waiting, with its attention", () => {
  const view = project(pausedRun);
  assert.equal(view.status, "needs_action");
  assert.deepEqual(view.attentions.map((item) => item.title), ["Run paused on the usage limit"]);
  const automatic = project([...pausedRun.slice(0, 2), event(3, "run.paused", { runId: "run_old", autoContinue: true })]);
  assert.equal(automatic.status, "queued");
  assert.equal(automatic.attentions.length, 0);
});

test("a pause no longer holds the workstream once a later run exists, superseding event or not", () => {
  const superseded = event(4, "run.cancelled", { runId: "run_old", reason: "Superseded by a later run on this workstream." });
  for (const [name, between] of [["old log", []], ["superseded", [superseded]]] as const) {
    const later = [...pausedRun, ...between, runQueued(5, "run_new")];
    assert.equal(project(later).status, "queued", name);
    const running = [...later, event(6, "run.started", { runId: "run_new" })];
    assert.equal(project(running).status, "running", name);
    const completed = project([...running, event(7, "run.completed", { runId: "run_new", summary: "done" })]);
    assert.equal(completed.status, "ready_to_merge", name);
    assert.deepEqual(completed.attentions, [], name);
  }
});

test("the header counts the whole branch a run reported, not the files of a merge commit", () => {
  const work = [
    runQueued(1, "run_a"),
    event(2, "file.changed", { runId: "run_a", path: "src/a.ts", additions: 10, deletions: 1 }),
    event(3, "git.commit", { runId: "run_a", sha: "aaa", subject: "Work", branch: "agent/work" }),
  ];
  // No run reported the branch yet: the per-file events are all there is.
  assert.deepEqual(
    (({ filesChanged, additions, deletions, commits }) => ({ filesChanged, additions, deletions, commits }))(project(work).stats),
    { filesChanged: 1, additions: 10, deletions: 1, commits: 1 },
  );

  const merged = [
    ...work,
    event(4, "run.completed", { runId: "run_a", summary: "done", branchDiffstat: { files: 1, additions: 10, deletions: 1 } }),
    runQueued(5, "run_b"),
    // What a merge of the base reported before it was limited to the paths it resolved.
    ...Array.from({ length: 244 }, (_, index) =>
      event(6 + index, "file.changed", { runId: "run_b", path: `base/${index}.ts`, additions: 70, deletions: 70 }),
    ),
    event(300, "git.commit", { runId: "run_b", sha: "bbb", subject: "Merge main into agent/work", branch: "agent/work", parents: ["aaa", "ccc"] }),
    event(301, "run.completed", { runId: "run_b", summary: "merged", diffstat: { files: 245, additions: 99, deletions: 9 }, branchDiffstat: { files: 2, additions: 14, deletions: 1 } }),
  ];
  const stats = project(merged).stats;
  assert.equal(stats.filesChanged, 2);
  assert.equal(stats.additions, 14);
  assert.equal(stats.deletions, 1);
  assert.equal(stats.commits, 2);

  // A later run that reports nothing keeps the last measured branch.
  const unmeasured = project([...merged, runQueued(302, "run_c"), event(303, "run.completed", { runId: "run_c", summary: "" })]);
  assert.equal(unmeasured.stats.filesChanged, 2);

  // Before the event carried the branch figure, a forge run's diffstat was it; a mirror run's was that run alone.
  const leased = (worktree: string) => event(2, "run.leased", { runId: "run_a", runtimeId: "rt", epoch: 1, branch: "agent/work", worktree });
  const earlier = (worktree: string) =>
    project([
      runQueued(1, "run_a"),
      leased(worktree),
      event(3, "file.changed", { runId: "run_a", path: "src/a.ts", additions: 10, deletions: 1 }),
      event(4, "file.changed", { runId: "run_a", path: "src/b.ts", additions: 5, deletions: 0 }),
      event(5, "run.completed", { runId: "run_a", summary: "", diffstat: { files: 1, additions: 3, deletions: 2 } }),
    ]).stats;
  assert.equal(earlier("").filesChanged, 1);
  assert.equal(earlier("").additions, 3);
  assert.equal(earlier("/data/ws/home").filesChanged, 2);
  assert.equal(earlier("/data/ws/home").additions, 15);
});

test("finishing a workstream archives it, and work someone still wants stays listed", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  const store = new EventStore(db);
  const seed = async (id: string, kind = "work") => {
    await db.rows(`insert into workstreams (id, project_id, title, branch, kind) values ($1, 'proj_1', $1, 'b', $2)`, [id, kind]);
  };
  const archivedReason = async (id: string) => {
    const row = await db.one<{ archived: boolean; status: string }>(`select archived, status from workstreams where id = $1`, [id]);
    const events = await db.rows<{ type: string; payload: { reason?: string }; actor_id: string; run_id: string | null; turn_id: string | null; chat_id: string }>(
      `select type, payload, actor_id, run_id, turn_id, chat_id from events where workstream_id = $1 and type = 'workstream.archived' order by seq`,
      [id],
    );
    return { archived: row!.archived, status: row!.status, events };
  };

  await seed("ws_done");
  await store.append("ws_done", [parseEvent({ type: "workstream.integrated", payload: { branch: "b" } })]);
  const done = await archivedReason("ws_done");
  assert.equal(done.archived, true);
  assert.equal(done.status, "done");
  assert.equal(done.events.length, 1);
  assert.equal(done.events[0]!.actor_id, "system");
  assert.equal(done.events[0]!.run_id, null);
  assert.equal(done.events[0]!.turn_id, null);
  assert.equal(done.events[0]!.chat_id, "ws_done");
  assert.deepEqual(done.events[0]!.payload, { reason: "finished: done" });

  await store.append("ws_done", [parseEvent({ type: "workstream.unarchived", payload: {} })]);
  const restored = await archivedReason("ws_done");
  assert.equal(restored.archived, false);
  assert.equal(restored.events.length, 1);

  await seed("ws_cancel");
  await store.append("ws_cancel", [
    parseEvent({ type: "run.queued", payload: { runId: "run_c", taskId: "task_c", attempt: 1, adapter: "scripted", model: "m" } }),
    parseEvent({ type: "run.cancelled", payload: { runId: "run_c", reason: "stop" } }),
  ]);
  const cancelled = await archivedReason("ws_cancel");
  assert.equal(cancelled.archived, true);
  assert.equal(cancelled.status, "cancelled");
  assert.deepEqual(cancelled.events[0]!.payload, { reason: "finished: cancelled" });

  await seed("ws_open");
  await store.append("ws_open", [
    parseEvent({ type: "change.opened", payload: { provider: "github", number: 4, url: "https://forge/pr/4", head: "b", base: "main" } }),
    parseEvent({ type: "run.queued", payload: { runId: "run_o", taskId: "task_o", attempt: 1, adapter: "scripted", model: "m" } }),
    parseEvent({ type: "run.cancelled", payload: { runId: "run_o", reason: "stop" } }),
  ]);
  const open = await archivedReason("ws_open");
  assert.equal(open.archived, false);
  assert.equal(open.events.length, 0);

  await seed("ws_fail");
  await store.append("ws_fail", [
    parseEvent({ type: "run.queued", payload: { runId: "run_f", taskId: "task_f", attempt: 1, adapter: "scripted", model: "m" } }),
    parseEvent({ type: "run.failed", payload: { runId: "run_f", error: "boom" } }),
  ]);
  const failed = await archivedReason("ws_fail");
  assert.equal(failed.archived, false);
  assert.equal(failed.status, "needs_action");

  await seed("ws_live");
  await store.append("ws_live", [
    parseEvent({ type: "run.queued", payload: { runId: "run_l", taskId: "task_l", attempt: 1, adapter: "scripted", model: "m" } }),
    parseEvent({ type: "run.started", payload: { runId: "run_l", adapter: "scripted", model: "m" } }),
  ]);
  assert.equal((await archivedReason("ws_live")).archived, false);

  await seed("ws_held");
  await store.append("ws_held", [
    parseEvent({ type: "workstream.unpushed.held", payload: { runtimeId: "rt", runtimeName: "Box", sha: "abc" } }),
    parseEvent({ type: "workstream.integrated", payload: { branch: "b" } }),
  ]);
  const held = await archivedReason("ws_held");
  assert.equal(held.archived, false);
  assert.equal(held.status, "done");

  await seed("ws_closed");
  await store.append("ws_closed", [
    parseEvent({ type: "run.queued", payload: { runId: "run_x", taskId: "task_x", attempt: 1, adapter: "scripted", model: "m" } }),
    parseEvent({ type: "run.completed", payload: { runId: "run_x", summary: "done" } }),
    parseEvent({ type: "change.observed", payload: { status: { url: "https://forge/pr/9", number: 9, provider: "github", state: "closed", merged: false } } }),
  ]);
  const closed = await archivedReason("ws_closed");
  assert.equal(closed.archived, true);
  assert.deepEqual(closed.events[0]!.payload, { reason: "finished: change closed" });

  await seed("ws_inv", "investigation");
  await store.append("ws_inv", [
    parseEvent({ type: "run.queued", payload: { runId: "run_i", taskId: "task_i", attempt: 1, adapter: "scripted", model: "m" } }),
    parseEvent({ type: "run.completed", payload: { runId: "run_i", summary: "reported" } }),
  ]);
  const investigation = await archivedReason("ws_inv");
  assert.equal(investigation.status, "done");
  assert.equal(investigation.archived, true);
  assert.deepEqual(investigation.events[0]!.payload, { reason: "finished: done" });
});
