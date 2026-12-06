import assert from "node:assert/strict";
import test from "node:test";
import { CommandService } from "./commands";
import { EventStore } from "./store";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import {
  MAX_RUN_RECOVERIES,
  markRunResumed,
  observeCheckpointEvent,
  readRunCheckpoint,
  recordRunInterruption,
  recordRunRecovery,
  saveRunCheckpoint,
  safePointOf,
} from "./run-checkpoint";

type Row = Record<string, any>;

async function fixture(t: test.TestContext, status = "stalled") {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','One','one');
    insert into workstreams (id, project_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','Work','Work','needs_action','agent/work','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('work_1','ws_1','Work','Work','low','running',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, profile_id, branch)
      values ('run_1','work_1','ws_1',1,'${status}','scripted','scripted/deterministic',null,'agent/work');
  `);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  return { db, store, commands };
}

const eventTypes = async (db: Db, runId: string): Promise<string[]> =>
  (await db.rows<Row>(`select type from events where run_id = $1 order by seq`, [runId])).map((row) => String(row.type));

test("a parked run resumes the same run, not a second attempt", async (t) => {
  const f = await fixture(t);
  await saveRunCheckpoint(f.db, {
    runId: "run_1",
    workstreamId: "ws_1",
    branch: "agent/work",
    worktreePath: "/tmp/home/ws_1",
    baseSha: "a".repeat(40),
    headSha: "b".repeat(40),
    resumeSessionId: "sess_1",
  });
  await f.db.rows(
    `update run_checkpoints set recoveries = $1, interruptions = 4, last_interrupted_at = now(),
       parked_reason = 'Parked after 3 automatic recovery attempts. Resume this run.'
     where run_id = 'run_1'`,
    [MAX_RUN_RECOVERIES],
  );
  await f.db.rows(`update runs set error = 'Parked after 3 automatic recovery attempts.' where id = 'run_1'`);

  const resumed = await f.commands.execute({ type: "task.retry", payload: { runId: "run_1" } } as any);

  assert.equal(resumed.ok, true);
  assert.equal((resumed as any).result.runId, "run_1", "the same run is resumed");
  const runs = await f.db.rows<Row>(`select id, status, attempt from runs order by attempt`);
  assert.deepEqual(runs, [{ id: "run_1", status: "queued", attempt: 1 }], "no second attempt or branch was opened");
  const checkpoint = await readRunCheckpoint(f.db, "run_1");
  assert.equal(checkpoint?.parkedReason, null);
  assert.equal(checkpoint?.recoveries, 0, "a person's resume grants a fresh recovery budget");
  assert.equal(checkpoint?.interruptions, 4, "the evidence of what happened is kept");
  assert.deepEqual(await eventTypes(f.db, "run_1"), ["run.queued"]);
  assert.equal(
    (await f.db.rows<Row>(`select 1 as found from events where type = 'attention.resolved' and payload->>'dedupeKey' = 'run-failed:run_1'`)).length,
    1,
    "the parked attention is cleared by the resume",
  );
});

test("a stalled run without a recovery checkpoint still retries as a new attempt", async (t) => {
  const f = await fixture(t);
  const resumed = await f.commands.execute({ type: "task.retry", payload: { runId: "run_1" } } as any);
  assert.equal(resumed.ok, true);
  const runs = await f.db.rows<Row>(`select id, status, attempt from runs order by attempt`);
  assert.equal(runs.length, 2);
  assert.equal(runs[1].attempt, 2);
  assert.equal(runs[1].status, "queued");
});

test("the checkpoint tracks steps and commits, and records interruption then resume once", async (t) => {
  const f = await fixture(t, "leased");
  await saveRunCheckpoint(f.db, {
    runId: "run_1",
    workstreamId: "ws_1",
    branch: "agent/work",
    worktreePath: "/tmp/home/ws_1",
    baseSha: "a".repeat(40),
  });
  await observeCheckpointEvent(f.db, "run_1", { type: "run.progress", payload: { step: 2, total: 5 } }, 10);
  const sha = "c".repeat(40);
  await observeCheckpointEvent(f.db, "run_1", { type: "git.commit", payload: { sha } }, 11);
  let checkpoint = await readRunCheckpoint(f.db, "run_1");
  assert.equal(checkpoint?.stepsDone, 2);
  assert.equal(checkpoint?.stepsTotal, 5);
  assert.equal(checkpoint?.headSha, null, "a commit the worker made has not left its computer");
  assert.equal(checkpoint?.localHeadSha, sha);
  assert.equal(checkpoint?.safeEventSeq, 11);

  const interrupted = await recordRunInterruption(
    f.db,
    { id: "run_1", workstream_id: "ws_1", branch: "agent/work", worktree_path: "/tmp/home/ws_1" },
    "lease expired — worker stopped heartbeating",
  );
  assert.equal(interrupted.interruptions, 1);
  assert.ok(interrupted.lastInterruptedAt);
  assert.equal(safePointOf(interrupted, true), `commit ${sha.slice(0, 12)}`, "where it was made");
  assert.equal(
    safePointOf(interrupted),
    `the run's start; its commits up to ${sha.slice(0, 12)} may exist only on the computer that ran it`,
    "anywhere else",
  );
  await observeCheckpointEvent(f.db, "run_1", { type: "git.pushed", payload: { sha } });
  assert.equal(safePointOf(await readRunCheckpoint(f.db, "run_1")), `commit ${sha.slice(0, 12)}`, "once pushed, everywhere");

  const firstResume = await markRunResumed(f.db, "run_1");
  assert.ok(firstResume, "the reconnect is recorded once");
  assert.equal(firstResume?.recoveries, 0, "a same-process reconnect spends no recovery");
  assert.equal(await markRunResumed(f.db, "run_1"), null, "a heartbeat loop does not repeat the resume");

  const recovery = await recordRunRecovery(f.db, "run_1");
  assert.equal(recovery?.recoveries, 1);
  checkpoint = await readRunCheckpoint(f.db, "run_1");
  assert.equal(checkpoint?.recoveries, 1);
});
