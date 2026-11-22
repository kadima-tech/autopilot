import assert from "node:assert/strict";
import test from "node:test";
import { parseEvent } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { refreshWorkstream } from "./projector";
import { reconcileEndedRuns } from "./run-reconcile";
import { EventStore } from "./store";

test("a run the table records as ended gets its ending event, so the workstream stops showing it as running", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const store = new EventStore(db);
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1', 'proj_1', 'W', 'ws/w')`);
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1', 'ws_1', 'T')`);
  await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ('run_1', 'task_1', 'ws_1', 'scripted', 'queued')`);
  // A steering interrupt stopped the run; the API restarted before the worker's completion.
  await store.append("ws_1", [
    parseEvent({ type: "run.queued", payload: { runId: "run_1", taskId: "task_1", attempt: 1, adapter: "scripted", model: "" } }),
    parseEvent({ type: "run.started", payload: { runId: "run_1", adapter: "scripted", model: "" } }),
    parseEvent({ type: "run.stop.requested", payload: { runId: "run_1" } }),
  ]);
  const status = async () => (await db.one<{ status: string }>(`select status from workstreams where id = 'ws_1'`))?.status;

  assert.equal(await reconcileEndedRuns(db, store), 1);
  await refreshWorkstream(db, "ws_1");
  assert.notEqual(await status(), "running");
  const ended = await db.one<{ type: string; payload: { reason: string } }>(`select type, payload from events where run_id = 'run_1' order by seq desc limit 1`);
  assert.equal(ended?.type, "run.cancelled");
  assert.match(ended!.payload.reason, /final report was not received/);
  assert.equal(await reconcileEndedRuns(db, store), 0, "only once");
});

test("a completion whose report arrived before a restart gets its ending event instead of running again", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const store = new EventStore(db);
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'P', 'p')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_1', 'proj_1', 'W', 'ws/w')`);
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1', 'ws_1', 'T')`);
  await db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ('run_1', 'task_1', 'ws_1', 'scripted', 'queued')`);
  await store.append("ws_1", [
    parseEvent({ type: "run.queued", payload: { runId: "run_1", taskId: "task_1", attempt: 1, adapter: "scripted", model: "" } }),
    parseEvent({ type: "run.started", payload: { runId: "run_1", adapter: "scripted", model: "" } }),
  ]);
  // The worker's report was stored; the screenshot step was still running when the API stopped.
  await db.rows(`update runs set summary = 'Done.', finished_at = now() where id = 'run_1'`);

  assert.equal(await reconcileEndedRuns(db, store), 1);
  const ended = await db.one<{ type: string; payload: { summary: string } }>(`select type, payload from events where run_id = 'run_1' order by seq desc limit 1`);
  assert.equal(ended?.type, "run.completed");
  assert.equal(ended?.payload.summary, "Done.");
  await refreshWorkstream(db, "ws_1");
  assert.equal((await db.one<{ status: string }>(`select status from runs where id = 'run_1'`))?.status, "completed");
});
