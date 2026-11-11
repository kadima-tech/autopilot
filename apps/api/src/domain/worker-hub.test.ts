import assert from "node:assert/strict";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import test from "node:test";
import { WebSocket } from "ws";
import type { ControlToWorker } from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import type { CommandService } from "./commands";
import type { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { WorkerHub } from "./worker-hub";

type LeaseMessage = Extract<ControlToWorker, { type: "lease" }>;

interface Fixture {
  db: Db;
  hub: WorkerHub;
  completed: Array<{ runId: string; status: string }>;
  connect(runtimeId: string): Promise<FakeWorker>;
}

class FakeWorker {
  readonly received: ControlToWorker[] = [];
  private waiters: Array<() => void> = [];

  constructor(readonly ws: WebSocket) {
    ws.on("message", (raw) => {
      this.received.push(JSON.parse(String(raw)) as ControlToWorker);
      for (const wake of this.waiters.splice(0)) wake();
    });
  }

  send(msg: unknown) {
    this.ws.send(JSON.stringify(msg));
  }

  async next<T extends ControlToWorker>(match: (msg: ControlToWorker) => msg is T, timeoutMs = 5000): Promise<T> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const found = this.received.find(match);
      if (found) {
        this.received.splice(this.received.indexOf(found), 1);
        return found;
      }
      if (Date.now() > deadline) throw new Error("timed out waiting for a control-plane message");
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, 50);
        this.waiters.push(() => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
  }

  leases(): LeaseMessage[] {
    return this.received.filter((msg): msg is LeaseMessage => msg.type === "lease");
  }
}

const isLease = (msg: ControlToWorker): msg is LeaseMessage => msg.type === "lease";
const isError = (msg: ControlToWorker): msg is Extract<ControlToWorker, { type: "error" }> => msg.type === "error";
const isHelloOk = (msg: ControlToWorker): msg is Extract<ControlToWorker, { type: "hello.ok" }> =>
  msg.type === "hello.ok";

async function until(check: () => Promise<boolean>, timeoutMs = 5000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!(await check())) {
    if (Date.now() > deadline) throw new Error("condition not reached in time");
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
}

async function fixture(t: { after: (fn: () => Promise<void>) => void }): Promise<Fixture> {
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const completed: Fixture["completed"] = [];
  const commands = {
    completeRun: async (runId: string, status: string) => {
      completed.push({ runId, status });
      await db.rows(`update runs set status = $2, finished_at = now() where id = $1`, [runId, status]);
    },
  } as unknown as CommandService;
  const hub = new WorkerHub(db, store, commands, {} as RepoManager, "http://127.0.0.1:0");
  const server: Server = createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  hub.attach(server);
  const port = (server.address() as AddressInfo).port;
  const sockets: WebSocket[] = [];

  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'One', 'one')`);

  t.after(async () => {
    hub.stop();
    for (const ws of sockets) ws.terminate();
    // The hub's disconnect handler and any in-flight dispatch pass still write;
    // closing the database under them fails after the test has ended.
    await until(async () => {
      const online = await db.rows(`select id from runtimes where status = 'online'`);
      return online.length === 0 && !(hub as unknown as { ticking: boolean }).ticking;
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await db.close();
  });

  return {
    db,
    hub,
    completed,
    async connect(runtimeId: string) {
      await db.rows(
        `insert into runtimes (id, name, token) values ($1, $1, 'secret') on conflict (id) do nothing`,
        [runtimeId],
      );
      const ws = new WebSocket(`ws://127.0.0.1:${port}/api/worker`);
      sockets.push(ws);
      await new Promise<void>((resolve, reject) => {
        ws.once("open", () => resolve());
        ws.once("error", reject);
      });
      const worker = new FakeWorker(ws);
      worker.send({
        type: "hello",
        runtimeId,
        token: "secret",
        name: runtimeId,
        host: "test-host",
        os: "linux",
        arch: "x64",
        capabilities: { adapters: ["scripted"], models: [], cwdWorktrees: true, maxConcurrent: 4 },
      });
      await worker.next(isHelloOk);
      return worker;
    },
  };
}

async function queueRun(db: Db, id: string, workstreamId = `ws_${id}`): Promise<void> {
  await db.rows(
    `insert into workstreams (id, project_id, title, branch) values ($1, 'proj_1', $1, $1)
     on conflict (id) do nothing`,
    [workstreamId],
  );
  await db.rows(`insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')`, [`task_${id}`, workstreamId]);
  await db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status) values ($1, $2, $3, 'scripted', 'queued')`,
    [id, `task_${id}`, workstreamId],
  );
}

async function runStatus(db: Db, runId: string): Promise<string | undefined> {
  return (await db.one<{ status: string }>(`select status from runs where id = $1`, [runId]))?.status;
}

async function eventTypes(db: Db, runId: string): Promise<string[]> {
  const rows = await db.rows<{ type: string }>(`select type from events where run_id = $1 order by seq`, [runId]);
  return rows.map((row) => row.type);
}

/** Leases live in the hub's memory; this ages one past its TTL without waiting a minute. */
function expireInMemory(hub: WorkerHub, runId: string) {
  const lease = (hub as unknown as { leases: Map<string, { expiresAt: number }> }).leases.get(runId);
  assert.ok(lease, `run ${runId} holds an in-memory lease`);
  lease.expiresAt = 0;
}

test("a write carrying a stale lease epoch is rejected and not recorded", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const worker = await f.connect("rt_a");
  const lease = await worker.next(isLease);
  assert.equal(lease.runId, "run_1");
  assert.equal(lease.epoch, 1);

  worker.send({
    type: "event",
    runId: "run_1",
    leaseId: lease.leaseId,
    epoch: lease.epoch - 1,
    event: { type: "run.progress", payload: { message: "zombie" } },
  });
  const rejected = await worker.next(isError);
  assert.match(rejected.message, /stale lease epoch for run run_1/);

  worker.send({
    type: "complete",
    runId: "run_1",
    leaseId: lease.leaseId,
    epoch: lease.epoch + 1,
    status: "completed",
  });
  await worker.next(isError);
  assert.deepEqual(f.completed, []);

  worker.send({
    type: "event",
    runId: "run_1",
    leaseId: lease.leaseId,
    epoch: lease.epoch,
    event: { type: "run.progress", payload: { message: "live" } },
  });
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.progress"));
  const progress = await f.db.rows<{ payload: { message: string } }>(
    `select payload from events where run_id = 'run_1' and type = 'run.progress'`,
  );
  assert.deepEqual(
    progress.map((row) => row.payload.message),
    ["live"],
  );

  worker.send({ type: "complete", runId: "run_1", leaseId: lease.leaseId, epoch: lease.epoch, status: "completed" });
  await until(async () => f.completed.length === 1);
  assert.deepEqual(f.completed, [{ runId: "run_1", status: "completed" }]);
});

test("a re-leased run fences out the worker holding the previous epoch", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const zombie = await f.connect("rt_a");
  const first = await zombie.next(isLease);

  expireInMemory(f.hub, "run_1");
  f.hub.wake();
  await until(async () => (await runStatus(f.db, "run_1")) === "stalled");

  await f.db.rows(`update runs set status = 'queued' where id = 'run_1'`);
  f.hub.wake();
  const second = await zombie.next(isLease);
  assert.equal(second.runId, "run_1");
  assert.equal(second.epoch, first.epoch + 1);
  assert.notEqual(second.leaseId, first.leaseId);

  zombie.send({
    type: "complete",
    runId: "run_1",
    leaseId: first.leaseId,
    epoch: first.epoch,
    status: "failed",
    error: "late write from the first attempt",
  });
  const rejected = await zombie.next(isError);
  assert.match(rejected.message, /stale lease epoch/);
  assert.deepEqual(f.completed, []);
  assert.equal(await runStatus(f.db, "run_1"), "leased");
});

test("an expired lease marks the run stalled and records why", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const worker = await f.connect("rt_a");
  const lease = await worker.next(isLease);

  expireInMemory(f.hub, "run_1");
  f.hub.wake();
  await until(async () => (await runStatus(f.db, "run_1")) === "stalled");

  const row = await f.db.one<{ status: string }>(`select status from leases where id = $1`, [lease.leaseId]);
  assert.equal(row?.status, "expired");
  const stalled = await f.db.one<{ payload: { reason: string } }>(
    `select payload from events where run_id = 'run_1' and type = 'run.stalled'`,
  );
  assert.match(stalled?.payload.reason ?? "", /lease expired/);

  // A heartbeat for the expired lease no longer renews anything.
  worker.send({ type: "heartbeat", runId: "run_1", leaseId: lease.leaseId, epoch: lease.epoch });
  worker.send({
    type: "event",
    runId: "run_1",
    leaseId: lease.leaseId,
    epoch: lease.epoch,
    event: { type: "run.progress", payload: { message: "too late" } },
  });
  await worker.next(isError);
  assert.equal(await runStatus(f.db, "run_1"), "stalled");
});

test("two workers cannot both hold the lease for one run", async (t) => {
  const f = await fixture(t);
  const a = await f.connect("rt_a");
  const b = await f.connect("rt_b");
  await queueRun(f.db, "run_1");
  f.hub.wake();

  await until(async () => (await runStatus(f.db, "run_1")) === "leased");
  // Give a second dispatch pass the chance to (wrongly) grant it again.
  f.hub.wake();
  await new Promise((resolve) => setTimeout(resolve, 200));

  const granted = [...a.leases(), ...b.leases()].filter((lease) => lease.runId === "run_1");
  assert.equal(granted.length, 1);
  const active = await f.db.rows(`select id from leases where run_id = 'run_1' and status = 'active'`);
  assert.equal(active.length, 1);
});

test("runs on one workstream are leased one at a time", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1", "ws_shared");
  await queueRun(f.db, "run_2", "ws_shared");
  const worker = await f.connect("rt_a");
  const first = await worker.next(isLease);
  assert.equal(first.runId, "run_1");

  f.hub.wake();
  await new Promise((resolve) => setTimeout(resolve, 200));
  assert.equal(worker.leases().length, 0, "the second run waits for the first");
  assert.equal(await runStatus(f.db, "run_2"), "queued");

  worker.send({ type: "complete", runId: "run_1", leaseId: first.leaseId, epoch: first.epoch, status: "completed" });
  const second = await worker.next(isLease);
  assert.equal(second.runId, "run_2");
});

test("orphan reconciliation stalls every leased or running run and leaves the rest alone", async (t) => {
  const f = await fixture(t);
  for (const id of ["run_leased", "run_running", "run_queued", "run_done"]) await queueRun(f.db, id);
  await f.db.rows(`update runs set status = 'leased' where id = 'run_leased'`);
  await f.db.rows(`update runs set status = 'running' where id = 'run_running'`);
  await f.db.rows(`update runs set status = 'completed' where id = 'run_done'`);
  await f.db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at)
     values ('lease_1', 'run_leased', 'rt_gone', 1, now() + interval '1 minute'),
            ('lease_2', 'run_running', 'rt_gone', 3, now() + interval '1 minute')`,
  );

  const count = await f.hub.reconcileOrphanRuns("control plane restarted");

  assert.equal(count, 2);
  for (const id of ["run_leased", "run_running"]) {
    const run = await f.db.one<{ status: string; error: string; finished_at: unknown }>(
      `select status, error, finished_at from runs where id = $1`,
      [id],
    );
    assert.equal(run?.status, "stalled");
    assert.equal(run?.error, "control plane restarted");
    assert.ok(run?.finished_at);
    assert.deepEqual(await eventTypes(f.db, id), ["run.stalled"]);
  }
  const leases = await f.db.rows<{ status: string }>(`select status from leases order by id`);
  assert.deepEqual(
    leases.map((lease) => lease.status),
    ["expired", "expired"],
  );
  assert.equal(await runStatus(f.db, "run_queued"), "queued");
  assert.equal(await runStatus(f.db, "run_done"), "completed");
  assert.deepEqual(await eventTypes(f.db, "run_queued"), []);

  assert.equal(await f.hub.reconcileOrphanRuns("again"), 0, "reconciliation is idempotent");
});
