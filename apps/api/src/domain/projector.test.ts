import assert from "node:assert/strict";
import test from "node:test";
import type { StoredEvent } from "@autopilot/contracts";
import { parseCommand, parseEvent } from "@autopilot/contracts";
import { project } from "./projector";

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

  const query = sql[0] ?? "";
  assert.match(query, /type not in/);
  assert.match(query, /agent\.message/);
  assert.match(query, /tool\.call/);
  assert.match(query, /run\.progress/);
  assert.match(query, /payload->>'step'/);
});

test("a run paused on a usage limit needs the user only when nothing will continue it", () => {
  const paused = (autoContinue: boolean) =>
    event(2, "run.paused", { runId: "run_test", reason: "Paused on the 5-hour limit.", autoContinue });
  const waiting = project([queued, paused(true)]);
  assert.equal(waiting.attentions.length, 0);
  assert.equal(waiting.status, "queued");

  const manual = project([queued, paused(false)]);
  assert.equal(manual.status, "needs_action");
  assert.equal(manual.attentions[0]!.action, "retry");
  assert.match(manual.attentions[0]!.detail, /5-hour limit/);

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
