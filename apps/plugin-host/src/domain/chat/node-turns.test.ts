import assert from "node:assert/strict";
import test from "node:test";
import { containerFromContribution, leaseChat, setNodeContainers, type NodeTurnResult } from "@autopilot/contracts";
import { openMemoryDb } from "../../db/testing";
import { NodeTurnSource, enqueueNodeTurn, setNodeTurnHandlers } from "./node-turns";

const contribution = {
  id: "agent",
  kind: "node",
  title: "Example",
  capability: "example",
  prompt: ["role.review"],
  workspace: "scratch",
  leaseSession: true,
  activity: "intent-only",
  output: { kind: "json-file", file: "verdict.json", maxBytes: 65536 },
};

test("a plugin node queues a turn, the worker's JSON comes back, and the session resumes on the same workstream", async () => {
  assert.throws(() => leaseChat("example.plugin/agent"), /No node container/);
  const container = containerFromContribution("example.plugin", contribution);
  assert.ok(container);
  setNodeContainers([container]);
  const results: NodeTurnResult[] = [];
  setNodeTurnHandlers([{ agent: "example.plugin/agent", onResult: (result) => void results.push(result) }]);
  const db = await openMemoryDb();
  try {
    await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'One', 'one')`);
    await db.rows(
      `insert into workstreams (id, project_id, title, branch) values ('ws1', 'proj_1', 'One', 'ws1'), ('ws2', 'proj_1', 'Two', 'ws2')`,
    );
    await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1', 'ws1', 'Ticket')`);
    await db.rows(
      `insert into runs (id, task_id, workstream_id, adapter, status) values ('run_1', 'task_1', 'ws1', 'scripted', 'completed')`,
    );
    await db.rows(
      `insert into leases (id, run_id, runtime_id, epoch, expires_at) values ('lease_1', 'run_1', 'rt', 1, now())`,
    );
    await db.rows(
      `insert into sessions (id, run_id, workstream_id, harness_session_id, resumable) values ('sess_run', 'run_1', 'ws1', 'engineering-session', true)`,
    );

    const source = new NodeTurnSource(db);
    const first = await enqueueNodeTurn(db, {
      agent: "example.plugin/agent",
      projectId: "proj_1",
      workstreamId: "ws1",
      adapter: "scripted",
      title: "Review the change",
      objective: "Diff: README.md\nTicket: say hello",
      instructions: ["Return outcome approve or request_changes."],
    });
    const lease = await source.claimNext("rt", ["scripted"]);
    assert.ok(lease);
    assert.equal(lease.runId, first.id);
    assert.equal(lease.chat?.surface, "example.plugin/agent");
    assert.deepEqual(lease.chat?.promptParts, ["role.review"]);
    assert.equal(lease.chat?.session, "harness-resume");
    assert.equal(lease.chat?.output?.file, "verdict.json");
    assert.ok(lease.chat?.instructions?.some((line) => line.includes("request_changes")));
    assert.equal(lease.resumeSessionId, "engineering-session");
    assert.match(lease.workspace.path, /node-turns\/ws1\/session$/);

    await source.onEvent("rt", {
      runId: lease.runId,
      leaseId: lease.leaseId,
      epoch: lease.epoch,
      event: { type: "session.started", payload: { sessionId: "node-session", resumable: true } },
    });
    const verdict = { outcome: "approve", comments: ["Looks right."], appRunPassed: true };
    await source.onComplete("rt", {
      runId: lease.runId,
      leaseId: lease.leaseId,
      epoch: lease.epoch,
      status: "completed",
      summary: "Approved.",
      output: verdict,
    });
    assert.equal(results.length, 1);
    assert.equal(results[0]?.status, "completed");
    assert.deepEqual(results[0]?.output, verdict);
    assert.equal(results[0]?.workstreamId, "ws1");

    await enqueueNodeTurn(db, {
      agent: "example.plugin/agent",
      projectId: "proj_1",
      workstreamId: "ws1",
      adapter: "scripted",
      title: "Review again",
      objective: "The same workstream.",
    });
    const resumed = await source.claimNext("rt", ["scripted"]);
    assert.equal(resumed?.resumeSessionId, "node-session");

    await enqueueNodeTurn(db, {
      agent: "example.plugin/agent",
      projectId: "proj_1",
      workstreamId: "ws2",
      adapter: "scripted",
      title: "Another stream",
      objective: "A different workstream.",
    });
    const other = await source.claimNext("rt", ["scripted"]);
    assert.equal(other?.workstreamId, "ws2");
    assert.equal(other?.resumeSessionId, null);
  } finally {
    setNodeContainers([]);
    setNodeTurnHandlers([]);
    await db.close();
  }
});

test("a node turn can name the ticket it judges, and only a ticket of its own project", async () => {
  const db = await openMemoryDb();
  try {
    await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'One', 'one'), ('proj_2', 'Two', 'two')`);
    await db.rows(
      `insert into project_tasks (id, project_id, title) values ('pt_1', 'proj_1', 'Limit bursts'), ('pt_2', 'proj_2', 'Elsewhere')`,
    );
    const turn = { agent: "example.plugin/agent", projectId: "proj_1", adapter: "scripted", title: "Discovery", objective: "Inspect." };
    const queued = await enqueueNodeTurn(db, { ...turn, projectTaskId: "pt_1" });
    const row = await db.one<{ project_task_id: string | null; workstream_id: string | null }>(
      `select project_task_id, workstream_id from node_turns where id = $1`,
      [queued.id],
    );
    assert.equal(row?.project_task_id, "pt_1");
    assert.equal(row?.workstream_id, null);
    await assert.rejects(enqueueNodeTurn(db, { ...turn, projectTaskId: "pt_2" }), /not in this project/);
  } finally {
    await db.close();
  }
});
