import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import test from "node:test";
import { WebSocket } from "ws";
import {
  createRecoveryKey,
  createVaultKey,
  encryptHarnessCredential,
  runtimeFingerprint,
  sealVaultKeyForRecipient,
  wrapVaultKeyForRecovery,
  type ControlToWorker,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { CommandService } from "./commands";
import { DesignAgentService } from "./design-agent";
import { PlanningService } from "./planning";
import type { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { DUPLICATE_RUNTIME_CLOSE, WorkerHub } from "./worker-hub";
import { WORKER_HUB_LINK_HEADER, WORKER_HUB_LINK_PATH } from "./worker-hub-link";
import { saveCredential, saveVault } from "./harness-credentials";
import { until } from "../test-support";
import { decideApproval } from "./testing";

type LeaseMessage = Extract<ControlToWorker, { type: "lease" }>;

interface TestIdentity {
  publicKey: string;
  fingerprint: string;
}

interface Fixture {
  db: Db;
  hub: WorkerHub;
  planning: PlanningService;
  design: DesignAgentService;
  completed: Array<{ runId: string; status: string }>;
  connect(runtimeId: string, options?: ConnectOptions): Promise<FakeWorker>;
  open(options?: { silent?: boolean }): Promise<{ ws: WebSocket; worker: FakeWorker }>;
  hello(ws: WebSocket, runtimeId: string, options?: ConnectOptions, token?: string): FakeWorker;
}

interface ConnectOptions {
  protocol?: 1 | 2;
  maxConcurrent?: number;
  /** A known row's state before this hello; defaults to an approved device. */
  approvalState?: "approved" | "pending" | "removed" | "rejected";
  /** Omit to simulate a row that predates per-device keys. */
  publicKey?: string | null;
  fingerprint?: string | null;
  legacyUnclaimed?: boolean;
  /** The worker process id it registers; a different value means a restarted process. */
  incarnation?: string;
  /** Run ids the worker says it is still executing. */
  activeRuns?: string[];
  /** Do not pre-insert a runtime row (a genuinely unknown device). */
  unknown?: boolean;
  /** Never answer pings: a process that died without its socket closing. */
  silent?: boolean;
}

function newIdentity(): TestIdentity {
  const { publicKey } = generateKeyPairSync("x25519");
  const spki = publicKey.export({ type: "spki", format: "der" });
  const wire = `x25519:${spki.subarray(spki.length - 32).toString("base64url")}`;
  return { publicKey: wire, fingerprint: runtimeFingerprint(wire)! };
}

class FakeWorker {
  readonly received: ControlToWorker[] = [];
  private waiters: Array<() => void> = [];
  helloOk: Extract<ControlToWorker, { type: "hello.ok" }> | null = null;

  constructor(
    readonly ws: WebSocket,
    readonly protocol: 1 | 2 = 1,
    readonly identity: TestIdentity | null = null,
  ) {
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
const isVaultUpdate = (msg: ControlToWorker): msg is Extract<ControlToWorker, { type: "vault.update" }> =>
  msg.type === "vault.update";


async function fixture(t: { after: (fn: () => Promise<void>) => void }): Promise<Fixture> {
  const db = await seedAccounts(await openMemoryDb());
  const store = new EventStore(db);
  const completed: Fixture["completed"] = [];
  const commands = {
    completeRun: async (runId: string, status: string) => {
      completed.push({ runId, status });
      await db.rows(`update runs set status = $2, finished_at = now() where id = $1`, [runId, status]);
    },
  } as unknown as CommandService;
  const planning = new PlanningService(db, store, new CommandService(db, store, {} as any, {} as any), "/tmp/autopilot-hub-tests", "http://127.0.0.1:0");
  const design = new DesignAgentService(db, store, "/tmp/autopilot-hub-tests");
  const hub = new WorkerHub(db, store, commands, {} as RepoManager, "http://127.0.0.1:0", planning, design);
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
    planning,
    design,
    completed,
    async open(options: { silent?: boolean } = {}) {
      const ws = new WebSocket(`ws://127.0.0.1:${port}/api/worker`, { autoPong: !options.silent });
      sockets.push(ws);
      await new Promise<void>((resolve, reject) => {
        ws.once("open", () => resolve());
        ws.once("error", reject);
      });
      return { ws, worker: new FakeWorker(ws) };
    },
    hello(ws: WebSocket, runtimeId: string, options: ConnectOptions = {}, token = "secret") {
      const protocol = options.protocol ?? 1;
      const identity =
        options.publicKey === null
          ? null
          : {
              publicKey: options.publicKey ?? newIdentity().publicKey,
              fingerprint: options.fingerprint ?? "",
            };
      if (identity && !identity.fingerprint) {
        identity.fingerprint = runtimeFingerprint(identity.publicKey)!;
      }
      const worker = new FakeWorker(ws, protocol, identity);
      worker.send({
        type: "hello",
        runtimeId,
        token,
        name: runtimeId,
        host: "test-host",
        os: "linux",
        arch: "x64",
        ...(identity ? { publicKey: identity.publicKey, fingerprint: identity.fingerprint } : {}),
        ...(options.incarnation ? { incarnation: options.incarnation } : {}),
        ...(options.activeRuns ? { activeRuns: options.activeRuns } : {}),
        capabilities: {
          adapters: ["scripted", "codex", "claude"],
          models: [],
          cwdWorktrees: true,
          maxConcurrent: options.maxConcurrent ?? 4,
          ...(protocol === 2 ? { protocol: 2 } : {}),
        },
      });
      return worker;
    },
    async connect(runtimeId: string, options: ConnectOptions = {}) {
      const protocol = options.protocol ?? 1;
      const identity = newIdentity();
      const publicKey = options.publicKey === undefined ? identity.publicKey : options.publicKey;
      const fingerprint =
        options.fingerprint === undefined
          ? publicKey === null
            ? null
            : runtimeFingerprint(publicKey)
          : options.fingerprint;
      if (!options.unknown) {
        await db.rows(
          `insert into runtimes
             (id, name, token, public_key, fingerprint, approval_state, legacy_unclaimed)
           values ($1, $1, 'secret', $2, $3, $4, $5) on conflict (id) do nothing`,
          [
            runtimeId,
            publicKey,
            fingerprint,
            options.approvalState ?? "approved",
            options.legacyUnclaimed ?? false,
          ],
        );
      }
      const { ws, worker: opened } = await (this as Fixture).open({ silent: options.silent });
      const worker = (this as Fixture).hello(ws, runtimeId, { ...options, protocol, publicKey, fingerprint });
      // The raw socket already has a listener; hand the same message stream to
      // the identity-aware wrapper without creating a second socket.
      worker.received.push(...opened.received.splice(0));
      worker.helloOk = await worker.next(isHelloOk);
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

/** Ages one lease past its TTL without waiting a minute. */
function expireLease(hub: WorkerHub, runId: string): Promise<void> {
  return hub.expireLeaseNow(runId);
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

  await expireLease(f.hub, "run_1");
  f.hub.wake();
  const second = await zombie.next(isLease);
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.interrupted"));
  assert.equal(second.runId, "run_1");
  assert.equal(second.epoch, first.epoch + 1);
  assert.notEqual(second.leaseId, first.leaseId);
  assert.equal(await runStatus(f.db, "run_1"), "leased");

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

test("an expired lease is recorded, reclaimed by the same run, and resumed", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const worker = await f.connect("rt_a");
  const lease = await worker.next(isLease);

  await expireLease(f.hub, "run_1");
  f.hub.wake();
  const resumed = await worker.next(isLease);
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.resumed"));

  const row = await f.db.one<{ status: string }>(`select status from leases where id = $1`, [lease.leaseId]);
  assert.equal(row?.status, "expired");
  const interrupted = await f.db.one<{ payload: { reason: string; recoverable: boolean; safePoint: string } }>(
    `select payload from events where run_id = 'run_1' and type = 'run.interrupted'`,
  );
  assert.match(interrupted?.payload.reason ?? "", /lease expired/);
  assert.equal(interrupted?.payload.recoverable, true);
  assert.ok((interrupted?.payload.safePoint ?? "").length > 0);

  // The same run is leased again, on a new epoch; no second run or branch.
  assert.equal(resumed.runId, "run_1");
  assert.equal(resumed.epoch, lease.epoch + 1);
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.resumed"));
  const resumedEvent = await f.db.one<{ payload: { epoch: number; recovery: number }; created_at: string }>(
    `select payload, created_at from events where run_id = 'run_1' and type = 'run.resumed'`,
  );
  assert.equal(resumedEvent?.payload.epoch, lease.epoch + 1);
  assert.equal(resumedEvent?.payload.recovery, 1);
  assert.ok(resumedEvent?.created_at);

  // A heartbeat for the expired lease no longer renews anything.
  worker.send({ type: "heartbeat", runId: "run_1", leaseId: lease.leaseId, epoch: lease.epoch });
  await worker.next(isError);
  const checkpoint = await f.db.one<Record<string, any>>(`select * from run_checkpoints where run_id = 'run_1'`);
  assert.equal(checkpoint?.interruptions, 1);
  assert.equal(checkpoint?.recoveries, 1);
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

test("orphan reconciliation records an interruption and keeps the run adoptable, leaving the rest alone", async (t) => {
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
    const run = await f.db.one<{ status: string; error: string | null; finished_at: unknown }>(
      `select status, error, finished_at from runs where id = $1`,
      [id],
    );
    // The run stays leased so the same worker process can adopt it; only the
    // event log and checkpoint say it was interrupted.
    assert.ok(run?.status === "leased" || run?.status === "running");
    assert.equal(run?.error, null);
    assert.equal(run?.finished_at, null);
    assert.deepEqual(await eventTypes(f.db, id), ["run.interrupted"]);
    const checkpoint = await f.db.one<Record<string, any>>(`select * from run_checkpoints where run_id = $1`, [id]);
    assert.equal(checkpoint?.interruptions, 1);
    assert.ok(checkpoint?.last_interrupted_at);
  }
  const leases = await f.db.rows<{ status: string }>(`select status from leases order by id`);
  assert.deepEqual(
    leases.map((lease) => lease.status),
    ["active", "active"],
  );
  assert.equal(await runStatus(f.db, "run_queued"), "queued");
  assert.equal(await runStatus(f.db, "run_done"), "completed");
  assert.deepEqual(await eventTypes(f.db, "run_queued"), []);

  assert.equal(await f.hub.reconcileOrphanRuns("again"), 0, "reconciliation is idempotent");
});

test("a restarted worker process reclaims the run instead of adopting work it cannot run", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  // The old process died without its socket closing: it no longer answers pings.
  const firstWorker = await f.connect("rt_a", { incarnation: "worker-a", silent: true });
  const first = await firstWorker.next(isLease);
  f.hub.forgetLeases();
  await f.hub.recover("control plane restarted");
  assert.equal(await runStatus(f.db, "run_1"), "leased");
  assert.deepEqual(await eventTypes(f.db, "run_1"), ["run.leased", "run.interrupted"]);

  // Same runtime id, new process: it has no active children, so it must not
  // adopt the old lease. The same run is requeued and leased to it instead.
  const secondWorker = await f.connect("rt_a", {
    incarnation: "worker-b",
    publicKey: firstWorker.identity!.publicKey,
    fingerprint: firstWorker.identity!.fingerprint,
  });
  const second = await secondWorker.next(isLease);
  assert.equal(second.runId, "run_1");
  assert.equal(second.epoch, first.epoch + 1);
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.resumed"));

  firstWorker.send({
    type: "complete",
    runId: "run_1",
    leaseId: first.leaseId,
    epoch: first.epoch,
    status: "failed",
    error: "late write from the replaced process",
  });
  await firstWorker.next(isError);
  assert.deepEqual(f.completed, []);

  secondWorker.send({ type: "complete", runId: "run_1", leaseId: second.leaseId, epoch: second.epoch, status: "completed" });
  await until(async () => f.completed.length === 1);
  assert.deepEqual(f.completed, [{ runId: "run_1", status: "completed" }]);
});


test("a second worker process under a connected runtime id is refused and leaves the first one's run alone", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const firstWorker = await f.connect("rt_a", { incarnation: "worker-a", activeRuns: ["run_1"] });
  const lease = await firstWorker.next(isLease);

  // Another process on the same machine starts with the same RUNTIME_ID.
  const { ws } = await f.open();
  const closed = new Promise<number>((resolve) => ws.once("close", (code) => resolve(code)));
  const intruder = f.hello(ws, "rt_a", {
    incarnation: "worker-b",
    publicKey: firstWorker.identity!.publicKey,
    fingerprint: firstWorker.identity!.fingerprint,
  });
  const refusal = await intruder.next(isError);
  assert.match(refusal.message, /already connected from another worker process/);
  assert.equal(await closed, DUPLICATE_RUNTIME_CLOSE);

  // The first process still holds the run, and its socket still owns the id.
  assert.deepEqual(await eventTypes(f.db, "run_1"), ["run.leased"]);
  firstWorker.send({ type: "complete", runId: "run_1", leaseId: lease.leaseId, epoch: lease.epoch, status: "completed" });
  await until(async () => f.completed.length === 1);
  assert.deepEqual(f.completed, [{ runId: "run_1", status: "completed" }]);
});

test("a reconnecting worker that no longer runs the lease reclaims it at once", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const firstWorker = await f.connect("rt_a", { incarnation: "worker-a", activeRuns: ["run_1"] });
  const first = await firstWorker.next(isLease);

  f.hub.forgetLeases();
  await f.hub.recover("control plane restarted");
  assert.equal(await runStatus(f.db, "run_1"), "leased");

  // The same process reconnects, but its harness finished while the control
  // plane was down: it must not adopt a lease it cannot run.
  const secondWorker = await f.connect("rt_a", {
    incarnation: "worker-a",
    publicKey: firstWorker.identity!.publicKey,
    fingerprint: firstWorker.identity!.fingerprint,
    activeRuns: [],
  });
  const second = await secondWorker.next(isLease);
  assert.equal(second.runId, "run_1");
  assert.equal(second.epoch, first.epoch + 1);
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.resumed"));
});

test("a reconnecting worker process resumes the same lease after an API restart", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const firstWorker = await f.connect("rt_a", { incarnation: "worker-a" });
  const lease = await firstWorker.next(isLease);
  const { ws } = await f.open();
  const reconnected = f.hello(ws, "rt_a", {
    incarnation: "worker-a",
    publicKey: firstWorker.identity!.publicKey,
    fingerprint: firstWorker.identity!.fingerprint,
  });
  await reconnected.next(isHelloOk);

  f.hub.forgetLeases();
  await f.hub.recover("control plane restarted");
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.interrupted"));
  assert.equal(await runStatus(f.db, "run_1"), "leased");

  // The same worker process proves it is still there; a heartbeat resumes the
  // lease, and no second run or lease was created.
  const resumedWorker = new FakeWorker(ws);
  resumedWorker.send({ type: "heartbeat", runId: "run_1", leaseId: lease.leaseId, epoch: lease.epoch });
  await until(async () => (await eventTypes(f.db, "run_1")).includes("run.resumed"));
  assert.equal((await f.db.rows(`select id from leases where run_id = 'run_1'`)).length, 1);
  assert.equal((await f.db.rows(`select id from runs where id = 'run_1'`)).length, 1);
  const checkpoint = await f.db.one<Record<string, any>>(`select * from run_checkpoints where run_id = 'run_1'`);
  assert.equal(checkpoint?.interruptions, 1);
  assert.equal(checkpoint?.recoveries, 0, "a reconnect of the same process spends no recovery");

  resumedWorker.send({ type: "complete", runId: "run_1", leaseId: lease.leaseId, epoch: lease.epoch, status: "completed" });
  await until(async () => f.completed.length === 1);
});

test("recovery is bounded and parks the run with one explicit resume action", async (t) => {
  const f = await fixture(t);
  await queueRun(f.db, "run_1");
  const worker = await f.connect("rt_a");
  const lease = await worker.next(isLease);
  await f.db.rows(`update run_checkpoints set recoveries = 3 where run_id = 'run_1'`);

  await expireLease(f.hub, "run_1");
  f.hub.wake();
  await until(async () => (await runStatus(f.db, "run_1")) === "stalled");

  const stalled = await f.db.one<{ payload: { reason: string } }>(
    `select payload from events where run_id = 'run_1' and type = 'run.stalled'`,
  );
  assert.match(stalled?.payload.reason ?? "", /Parked after 3 automatic recovery attempts/);
  assert.match(stalled?.payload.reason ?? "", /Resume this run/);
  const checkpoint = await f.db.one<Record<string, any>>(`select * from run_checkpoints where run_id = 'run_1'`);
  assert.ok(checkpoint?.parked_reason);
  assert.equal(checkpoint?.recoveries, 3);
  assert.equal((await f.db.one<{ status: string }>(`select status from leases where id = $1`, [lease.leaseId]))?.status, "expired");

  // No further automatic lease: only a person can resume it.
  f.hub.wake();
  await new Promise((resolve) => setTimeout(resolve, 150));
  assert.equal(worker.leases().length, 0);
  assert.equal(await runStatus(f.db, "run_1"), "stalled");
});

/* ------------------------------------------------------------------ */
/* Protocol v1 and v2 workers on every surface                         */
/* ------------------------------------------------------------------ */

type Surface = "workstream" | "planning" | "design";

interface Turn {
  runId: string;
  status(): Promise<string | undefined>;
  /** Age the lease past its TTL the way this surface tracks it. */
  expire(): Promise<void>;
  /** The status an expired lease leaves behind. */
  expired: string;
}

let turnCount = 0;

async function queueTurn(f: Fixture, surface: Surface): Promise<Turn> {
  turnCount += 1;
  if (surface === "workstream") {
    const runId = `run_mixed_${turnCount}`;
    await queueRun(f.db, runId);
    f.hub.wake();
    return { runId, status: () => runStatus(f.db, runId), expire: () => expireLease(f.hub, runId), expired: "stalled" };
  }
  if (surface === "planning") {
    const conversation = await f.planning.create("proj_1");
    const runId = `pturn_mixed_${turnCount}`;
    await f.db.rows(
      `insert into chat_turns (id, surface, chat_id, conversation_id, request_key, adapter, model) values ($1, 'planning', $2, $2, $1, 'codex', 'codex/default')`,
      [runId, conversation.id],
    );
    f.hub.wake();
    const status = async () => (await f.db.one<{ status: string }>(`select status from chat_turns where id = $1`, [runId]))?.status;
    const expire = async () => {
      await f.db.rows(`update chat_turns set expires_at = now() - interval '1 second' where id = $1`, [runId]);
    };
    return { runId, status, expire, expired: "failed" };
  }
  const reviewId = `dreview_mixed_${turnCount}`;
  const runId = `designrun_mixed_${turnCount}`;
  await f.db.rows(
    `insert into design_reviews (id, project_id, title, brief, mode) values ($1, 'proj_1', 'Checkout', 'Brief', 'annotated-spec')`,
    [reviewId],
  );
  await f.db.rows(
    `insert into chat_turns (id, surface, chat_id, review_id, adapter, data) values ($1, 'design', $2, $2, 'claude', jsonb_build_object('stage', 'brief', 'request', $3::jsonb))`,
    [runId, reviewId, JSON.stringify({ objective: "Design checkout" })],
  );
  f.hub.wake();
  const status = async () => (await f.db.one<{ status: string }>(`select status from chat_turns where id = $1`, [runId]))?.status;
  const expire = async () => {
    await f.db.rows(`update chat_turns set expires_at = now() - interval '1 second' where id = $1`, [runId]);
  };
  return { runId, status, expire, expired: "failed" };
}

/** A lease message the way a worker of `protocol` sends it for `surface`. */
function wire(
  protocol: 1 | 2,
  surface: Surface,
  kind: "heartbeat" | "event" | "complete",
  body: Record<string, unknown>,
): Record<string, unknown> {
  if (protocol === 2) return { type: kind, surface, ...body };
  const prefix = surface === "workstream" ? "" : `${surface}.`;
  return { type: `${prefix}${kind}`, ...body };
}

function fenceOf(lease: LeaseMessage, overrides: Partial<{ leaseId: string; epoch: number }> = {}) {
  return { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, ...overrides };
}

const leaseFor = (runId: string) => (msg: ControlToWorker): msg is LeaseMessage => msg.type === "lease" && msg.runId === runId;
const staleErrorFor = (runId: string) => (msg: ControlToWorker): msg is Extract<ControlToWorker, { type: "error" }> =>
  msg.type === "error" && msg.message === `stale lease epoch for run ${runId}`;

const SURFACE_PURPOSE: Record<Surface, string | undefined> = { workstream: undefined, planning: "planning", design: "design" };

test("the hub advertises protocol v2 and sends chat beside purpose to v1 and v2 workers", async (t) => {
  const f = await fixture(t);
  for (const protocol of [1, 2] as const) {
    for (const surface of ["workstream", "planning", "design"] as Surface[]) {
      const runtimeId = `rt_${surface}_v${protocol}`;
      const worker = await f.connect(runtimeId, { protocol });
      assert.equal(worker.helloOk?.protocol, 2);
      const turn = await queueTurn(f, surface);
      const lease = await worker.next(leaseFor(turn.runId));
      assert.equal(lease.purpose, SURFACE_PURPOSE[surface]);
      assert.equal(lease.chat?.surface, surface);
      assert.equal(lease.chat?.workspace, surface === "workstream" ? "git-worktree" : "scratch");
      worker.ws.close();
      await until(async () => (await f.db.one<{ status: string }>(`select status from runtimes where id = $1`, [runtimeId]))?.status === "offline");
    }
  }
  const runtime = await f.db.one<{ capabilities: { protocol?: number } }>(`select capabilities from runtimes where id = 'rt_design_v2'`);
  assert.equal(runtime?.capabilities.protocol, 2);
});

for (const surface of ["workstream", "planning", "design"] as Surface[]) {
  for (const protocol of [1, 2] as const) {
    test(`${surface}, protocol v${protocol}: a stale epoch is rejected, the live lease completes, and late writes are fenced`, async (t) => {
      const f = await fixture(t);
      const worker = await f.connect("rt_a", { protocol });
      const turn = await queueTurn(f, surface);
      const lease = await worker.next(leaseFor(turn.runId));

      for (const fence of [fenceOf(lease, { epoch: lease.epoch - 1 }), fenceOf(lease, { epoch: lease.epoch + 1 }), fenceOf(lease, { leaseId: "lease_forged" })]) {
        worker.send(wire(protocol, surface, "event", { ...fence, event: { type: "run.progress", payload: { message: "zombie" } } }));
        await worker.next(staleErrorFor(turn.runId));
        worker.send(wire(protocol, surface, "complete", { ...fence, status: "failed", error: "zombie" }));
        await worker.next(staleErrorFor(turn.runId));
      }
      assert.equal(await turn.status(), surface === "workstream" ? "leased" : "running");
      assert.deepEqual(f.completed, []);

      worker.send(wire(protocol, surface, "heartbeat", fenceOf(lease)));
      worker.send(wire(protocol, surface, "complete", { ...fenceOf(lease), status: "failed", error: "harness exited" }));
      await until(async () => (await turn.status()) === "failed");
      if (surface === "workstream") assert.deepEqual(f.completed, [{ runId: turn.runId, status: "failed" }]);

      worker.send(wire(protocol, surface, "event", { ...fenceOf(lease), event: { type: "run.progress", payload: { message: "late" } } }));
      await worker.next(staleErrorFor(turn.runId));
      assert.equal(await turn.status(), "failed");
      assert.deepEqual(worker.received.filter(isError), [], "no other error was reported");
    });

    test(`${surface}, protocol v${protocol}: an expired lease ends the turn and fences its heartbeat`, async (t) => {
      const f = await fixture(t);
      const worker = await f.connect("rt_a", { protocol });
      const turn = await queueTurn(f, surface);
      const lease = await worker.next(leaseFor(turn.runId));

      await turn.expire();
      f.hub.wake();
      if (surface === "workstream") {
        await until(async () => (await eventTypes(f.db, turn.runId)).includes("run.interrupted"));
        assert.equal(await turn.status(), "leased", "the same run was reclaimed");
      } else {
        await until(async () => (await turn.status()) === turn.expired);
      }

      worker.send(wire(protocol, surface, "heartbeat", fenceOf(lease)));
      await worker.next(staleErrorFor(turn.runId));
      worker.send(wire(protocol, surface, "complete", { ...fenceOf(lease), status: "completed", summary: "too late" }));
      await worker.next(staleErrorFor(turn.runId));
      assert.equal(await turn.status(), surface === "workstream" ? "leased" : turn.expired);
    });
  }

  test(`${surface}: one v1 and one v2 worker never both hold a turn, and neither can write to the other's`, async (t) => {
    const f = await fixture(t);
    const v1 = await f.connect("rt_v1", { protocol: 1 });
    const v2 = await f.connect("rt_v2", { protocol: 2 });
    const turn = await queueTurn(f, surface);
    await until(async () => [...v1.leases(), ...v2.leases()].some((lease) => lease.runId === turn.runId));
    f.hub.wake();
    await new Promise((resolve) => setTimeout(resolve, 200));

    const granted = [...v1.leases(), ...v2.leases()].filter((lease) => lease.runId === turn.runId);
    assert.equal(granted.length, 1);
    const lease = granted[0]!;
    const [holder, other] = v1.leases().includes(lease) ? [v1, v2] : [v2, v1];

    other.send(wire(other.protocol, surface, "complete", { ...fenceOf(lease), status: "completed", summary: "stolen" }));
    await other.next(staleErrorFor(turn.runId));
    assert.equal(await turn.status(), surface === "workstream" ? "leased" : "running");

    holder.send(wire(holder.protocol, surface, "complete", { ...fenceOf(lease), status: "failed", error: "done" }));
    await until(async () => (await turn.status()) === "failed");
  });
}

test("a v2 message for an unknown surface is refused without touching any lease", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_a", { protocol: 2 });
  const turn = await queueTurn(f, "workstream");
  const lease = await worker.next(leaseFor(turn.runId));
  worker.send({ type: "complete", surface: "spreadsheet", ...fenceOf(lease), status: "completed" });
  const refused = await worker.next(isError);
  assert.match(refused.message, /unknown chat surface spreadsheet/);
  assert.equal(await turn.status(), "leased");
});

test("a v2 design complete hands its output to the design service as the artifact", async (t) => {
  const f = await fixture(t);
  const seen: unknown[] = [];
  const handle = f.design.handle.bind(f.design);
  f.design.handle = async (runtimeId, msg) => {
    seen.push(msg);
    return handle(runtimeId, msg);
  };
  const worker = await f.connect("rt_a", { protocol: 2 });
  const turn = await queueTurn(f, "design");
  const lease = await worker.next(leaseFor(turn.runId));
  worker.send({ type: "complete", surface: "design", ...fenceOf(lease), status: "failed", error: "stopped", output: { kind: "brief" } });
  await until(async () => (await turn.status()) === "failed");
  assert.deepEqual(seen, [{ type: "design.complete", ...fenceOf(lease), status: "failed", error: "stopped", artifact: { kind: "brief" } }]);
});

/* ------------------------------------------------------------------ */
/* Fairness across turn sources (C6)                                   */
/* ------------------------------------------------------------------ */

const surfaceOf = (lease: LeaseMessage) => lease.chat?.surface ?? "workstream";

async function completeLease(worker: FakeWorker, lease: LeaseMessage) {
  const surface = surfaceOf(lease) as Surface | "breakout";
  worker.send(wire(1, surface === "breakout" ? "planning" : surface, "complete", { ...fenceOf(lease), status: "failed", error: "done" }));
}

test("a full workstream queue does not hold back PM and design turns", async (t) => {
  const f = await fixture(t);
  const workstream: Turn[] = [];
  for (let i = 0; i < 6; i += 1) workstream.push(await queueTurn(f, "workstream"));
  const planning = [await queueTurn(f, "planning"), await queueTurn(f, "planning")];
  const design = [await queueTurn(f, "design"), await queueTurn(f, "design")];

  const worker = await f.connect("rt_a", { maxConcurrent: 3 });
  await until(async () => worker.leases().length === 3);
  const first = worker.leases();
  assert.deepEqual(new Set(first.map(surfaceOf)), new Set(["workstream", "planning", "design"]), "the first three grants cover every surface");

  // Each completion frees one slot; the next three grants again rotate surfaces.
  const order: string[] = [];
  for (const lease of first) {
    await completeLease(worker, lease);
    await until(async () => worker.leases().length > first.length + order.length);
    order.push(surfaceOf(worker.leases().at(-1)!));
  }
  assert.deepEqual(new Set(order), new Set(["workstream", "planning", "design"]));
  for (const turn of [...planning, ...design]) assert.notEqual(await turn.status(), "queued", `${turn.runId} was leased`);
  assert.equal((await Promise.all(workstream.map((turn) => turn.status()))).filter((status) => status === "queued").length, 4);
});

test("a full PM queue does not hold back a workstream run (the old dispatcher served PM turns first)", async (t) => {
  const f = await fixture(t);
  const planning: Turn[] = [];
  for (let i = 0; i < 5; i += 1) planning.push(await queueTurn(f, "planning"));
  const run = await queueTurn(f, "workstream");

  const worker = await f.connect("rt_a", { maxConcurrent: 1 });
  const seen: string[] = [];
  for (let grant = 0; grant < 2; grant += 1) {
    await until(async () => worker.leases().length === grant + 1);
    const lease = worker.leases()[grant]!;
    seen.push(lease.runId);
    await completeLease(worker, lease);
  }
  assert.ok(seen.includes(run.runId), `the workstream run is one of the first two grants (got ${seen.join(", ")})`);
});

test("a project runs more workers than its old cap while the computer has slots; a full computer refuses once", async (t) => {
  const f = await fixture(t);
  // The project's saved cap of 2 used to refuse the third start.
  await f.db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [
    JSON.stringify({ planning: { autonomy: "delegate", maxWorkers: 2 } }),
  ]);
  const commands = new CommandService(f.db, new EventStore(f.db), {} as RepoManager, {} as any);
  commands.attachHub(f.hub);
  for (let i = 0; i < 5; i += 1) await queueRun(f.db, `run_cap_${i}`);

  const worker = await f.connect("rt_a", { maxConcurrent: 6 });
  await until(async () => worker.leases().length === 5);
  assert.equal(await commands.capacityRefusal(), null, "five of six slots are busy, so a start is admitted");

  await queueRun(f.db, "run_cap_5");
  // A run queued straight into the table has no `run.queued` event to wake
  // dispatch; without this the lease waits for the 5s sweep and races `until`.
  f.hub.wake();
  await until(async () => worker.leases().length === 6);
  const refusal = String(await commands.capacityRefusal());
  assert.match(refusal, /^Every agent slot is in use: rt_a runs 6 of 6 agents at once\./);
  assert.doesNotMatch(refusal, /project worker limit/i);
  assert.equal(new Set(worker.leases().map((lease) => lease.runId)).size, 6, "no run was leased twice");
});

/* ------------------------------------------------------------------ */
/* Per-device identity and approval                                    */
/* ------------------------------------------------------------------ */

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function captureConsole(t: { after: (fn: () => void) => void }): string[] {
  const lines: string[] = [];
  const original = { log: console.log, warn: console.warn };
  console.log = (...args: unknown[]) => lines.push(args.map(String).join(" "));
  console.warn = (...args: unknown[]) => lines.push(args.map(String).join(" "));
  t.after(() => {
    console.log = original.log;
    console.warn = original.warn;
  });
  return lines;
}

async function runtimeRow(db: Db, id: string) {
  return db.one<{
    approval_state: string;
    public_key: string | null;
    fingerprint: string | null;
    approved_by: string | null;
    approved_at: Date | null;
    key_changed_at: Date | null;
    legacy_unclaimed: boolean;
  }>(`select approval_state, public_key, fingerprint, approved_by, approved_at, key_changed_at, legacy_unclaimed from runtimes where id = $1`, [id]);
}

test("an unknown runtime with only the shared worker token stays connected but pending", async (t) => {
  const f = await fixture(t);
  f.hub.configureAccess({ apiToken: "api-token-for-tests", workerToken: "secret" }, null);
  const logs = captureConsole(t);
  const worker = await f.connect("rt_pending", { unknown: true });
  assert.equal(worker.helloOk?.approval?.state, "pending");
  assert.equal(worker.helloOk?.approval?.keyChanged, false);
  const pending = await runtimeRow(f.db, "rt_pending");
  assert.equal(pending?.approval_state, "pending");
  assert.ok(pending?.fingerprint?.startsWith("rtfp-"));
  assert.ok(logs.some((line) => /pending approval/.test(line) && line.includes("rt_pending")));

  await queueRun(f.db, "run_pending");
  f.hub.wake();
  await sleep(300);
  assert.equal(worker.leases().length, 0, "a pending runtime receives no leases");
  assert.equal(await runStatus(f.db, "run_pending"), "queued");

  await decideApproval(f.db, "runtime", "rt_pending", "approved");
  await f.hub.reconcileRuntimes("rt_pending");
  f.hub.wake();
  const lease = await worker.next(isLease);
  assert.equal(lease.runId, "run_pending");
});

test("a known id with a different key returns to pending and never inherits approval", async (t) => {
  const f = await fixture(t);
  const first = await f.connect("rt_changed");
  assert.equal(first.helloOk?.approval?.state, "approved");
  first.ws.close();

  const newKey = newIdentity();
  const second = await f.connect("rt_changed", { publicKey: newKey.publicKey, fingerprint: newKey.fingerprint });
  assert.equal(second.helloOk?.approval?.state, "pending");
  assert.equal(second.helloOk?.approval?.keyChanged, true);
  const changed = await runtimeRow(f.db, "rt_changed");
  assert.equal(changed?.approval_state, "pending");
  assert.equal(changed?.fingerprint, newKey.fingerprint);
  assert.ok(changed?.key_changed_at, "the key-changed notice has a timestamp");
  assert.equal(changed?.approved_by, null);
  assert.equal(changed?.approved_at, null);

  await queueRun(f.db, "run_changed");
  f.hub.wake();
  await sleep(300);
  assert.equal(second.leases().length, 0);
  assert.equal(await runStatus(f.db, "run_changed"), "queued");
});

test("an existing pre-key runtime is grandfathered once onto its first key", async (t) => {
  const f = await fixture(t);
  const logs = captureConsole(t);
  const identity = newIdentity();
  await f.db.rows(
    `insert into runtimes (id, name, token, approval_state, legacy_unclaimed)
     values ('rt_legacy', 'rt_legacy', 'secret', 'approved', true)`,
  );
  const worker = await f.connect("rt_legacy", {
    approvalState: "approved",
    legacyUnclaimed: true,
    publicKey: identity.publicKey,
    fingerprint: identity.fingerprint,
  });
  assert.equal(worker.helloOk?.approval?.state, "approved");
  const row = await runtimeRow(f.db, "rt_legacy");
  assert.equal(row?.approval_state, "approved");
  assert.equal(row?.approved_by, "grandfathered");
  assert.equal(row?.fingerprint, identity.fingerprint);
  assert.equal(row?.legacy_unclaimed, false);
  assert.ok(logs.some((line) => /grandfathering/.test(line)));

  await queueRun(f.db, "run_legacy");
  f.hub.wake();
  const lease = await worker.next(isLease);
  assert.equal(lease.runId, "run_legacy");
});

test("rejecting a runtime disconnects it and refuses its key on reconnect", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_reject");
  assert.ok(worker.identity);
  await decideApproval(f.db, "runtime", "rt_reject", "rejected");
  f.hub.disconnectRuntime("rt_reject", 4003, "runtime rejected");
  await until(async () => (await runtimeRow(f.db, "rt_reject"))?.approval_state === "rejected");

  const { ws, worker: observed } = await f.open();
  observed.received.length = 0;
  const reconnected = f.hello(ws, "rt_reject", {
    publicKey: worker.identity!.publicKey,
    fingerprint: worker.identity!.fingerprint,
  });
  const error = await reconnected.next(isError);
  assert.match(error.message, /rejected/);
  await until(async () => ws.readyState === WebSocket.CLOSED);
});

test("removing an approved runtime disconnects it and it returns pending until approved again", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_remove");
  assert.ok(worker.identity);
  await decideApproval(f.db, "runtime", "rt_remove", "removed");
  await f.hub.reconcileRuntimes("rt_remove");
  await until(async () => (await runtimeRow(f.db, "rt_remove"))?.approval_state === "removed");

  const { ws } = await f.open();
  const reconnected = f.hello(ws, "rt_remove", {
    publicKey: worker.identity!.publicKey,
    fingerprint: worker.identity!.fingerprint,
  });
  const hello = await reconnected.next(isHelloOk);
  assert.equal(hello.approval?.state, "pending");

  await queueRun(f.db, "run_removed");
  f.hub.wake();
  await sleep(300);
  assert.equal(reconnected.leases().length, 0);

  await decideApproval(f.db, "runtime", "rt_remove", "approved");
  await f.hub.reconcileRuntimes("rt_remove");
  f.hub.wake();
  const lease = await reconnected.next(isLease);
  assert.equal(lease.runId, "run_removed");
});

test("a hello whose fingerprint disagrees with its public key is refused before any row is written", async (t) => {
  const f = await fixture(t);
  f.hub.configureAccess({ apiToken: "api-token-for-tests", workerToken: "secret" }, null);
  const { ws } = await f.open();
  const identity = newIdentity();
  const worker = f.hello(ws, "rt_bad_fingerprint", {
    publicKey: identity.publicKey,
    fingerprint: "rtfp-0000-0000-0000-0000-0000",
  });
  const error = await worker.next(isError);
  assert.match(error.message, /fingerprint/);
  await until(async () => ws.readyState === WebSocket.CLOSED);
  assert.equal(await runtimeRow(f.db, "rt_bad_fingerprint"), null);
});

test("the private key never appears in a request, log, error or database row", async (t) => {
  const f = await fixture(t);
  f.hub.configureAccess({ apiToken: "api-token-for-tests", workerToken: "secret" }, null);
  const logs = captureConsole(t);
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  const spki = publicKey.export({ type: "spki", format: "der" });
  const key = `x25519:${spki.subarray(spki.length - 32).toString("base64url")}`;
  const fingerprint = runtimeFingerprint(key)!;
  const privateKeyPem = privateKey.export({ type: "pkcs8", format: "der" }).toString("base64");

  const { ws } = await f.open();
  const requests: string[] = [];
  const send = ws.send.bind(ws);
  ws.send = ((data: string | Buffer, ...args: unknown[]) => {
    requests.push(String(data));
    return (send as (...inner: unknown[]) => void)(data, ...args);
  }) as typeof ws.send;

  const worker = f.hello(ws, "rt_secret", { publicKey: key, fingerprint });
  const hello = await worker.next(isHelloOk);
  assert.equal(hello.approval?.state, "pending");

  await queueRun(f.db, "run_secret");
  f.hub.wake();
  await sleep(250);
  // An error path too: a mismatched fingerprint must not echo key material.
  f.hello(ws, "rt_secret", { publicKey: key, fingerprint: "rtfp-0000-0000-0000-0000-0000" });
  await worker.next(isError);

  const rows = await f.db.rows(`select * from runtimes`);
  const everyRow = JSON.stringify(rows);
  const everyRequest = requests.join("\n");
  const everyMessage = JSON.stringify(worker.received);
  assert.ok(!everyRequest.includes(privateKeyPem), "the private key is not in any websocket request");
  assert.ok(!everyRow.includes(privateKeyPem), "the private key is not in any database row");
  assert.ok(!everyMessage.includes(privateKeyPem), "the private key is not in any response or error");
  assert.ok(!logs.join("\n").includes(privateKeyPem), "the private key is not in any API log");
  assert.ok(everyRow.includes(key), "the public key is what the row stores");
  assert.ok(everyRow.includes(fingerprint));
});

test("a vault change reaches an already connected approved runtime", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_live");
  assert.equal(worker.helloOk?.vaultKey ?? null, null, "no vault exists yet");

  const identity = worker.identity!;
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  const envelope = await sealVaultKeyForRecipient(vaultKey, identity.publicKey);
  const saved = await saveVault(f.db, {
    recoveryWrap,
    recipients: [{ kind: "runtime", id: "rt_live", fingerprint: identity.fingerprint, envelope }],
  });
  assert.equal(saved.ok, true, saved.ok ? "" : saved.error);
  await f.db.rows(
    `insert into harness_profiles (id, harness_id, name, config, settings)
     values ('prof_live','claude','Live','{"files":{}}'::jsonb,'{}'::jsonb)`,
  );
  const ciphertext = await encryptHarnessCredential(vaultKey, "sk-ant-oat01-live-secret");
  const attached = await saveCredential(f.db, {
    profileId: "prof_live",
    kind: "claude_code_oauth_token",
    ciphertext,
  });
  assert.equal(attached.ok, true, attached.ok ? "" : attached.error);

  await f.hub.pushVault();
  const update = await worker.next(isVaultUpdate);
  assert.deepEqual(update.vaultKey, envelope);
  assert.equal(update.credentials?.[0]?.profileId, "prof_live");
  assert.deepEqual(update.credentials?.[0]?.ciphertext, ciphertext);
  assert.equal(JSON.stringify(update).includes("sk-ant-oat01-live-secret"), false);
});

test("a pending runtime never receives a vault copy", async (t) => {
  const f = await fixture(t);
  const worker = await f.connect("rt_pending", { approvalState: "pending" });
  const vaultKey = await createVaultKey();
  const saved = await saveVault(f.db, {
    recoveryWrap: await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey()),
    recipients: [],
  });
  assert.equal(saved.ok, true);
  await f.hub.pushVault();
  await new Promise((resolve) => setTimeout(resolve, 150));
  assert.equal(worker.received.some((msg) => msg.type === "vault.update"), false);
});

test("a linked worker that answers the workspace probe at once is offered to the server's dispatcher, which is granted its run", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  const store = new EventStore(db);
  const commands = { completeRun: async () => undefined } as unknown as CommandService;
  const planning = new PlanningService(db, store, new CommandService(db, store, {} as any, {} as any), "/tmp/autopilot-hub-tests", "http://127.0.0.1:0");
  const design = new DesignAgentService(db, store, "/tmp/autopilot-hub-tests");
  const hub = new WorkerHub(db, store, commands, {} as RepoManager, "http://127.0.0.1:0", planning, design);
  hub.configureAccess({ apiToken: null, workerToken: null }, { path: "/tmp/autopilot-hub-tests/probe", id: "install_link" });
  const server: Server = createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  hub.attach(server, "link-secret");
  const port = (server.address() as AddressInfo).port;
  const link = new WebSocket(`ws://127.0.0.1:${port}${WORKER_HUB_LINK_PATH}`, { headers: { [WORKER_HUB_LINK_HEADER]: "link-secret" } });
  const frames: Array<{ type: string; id?: number; conn?: number; text?: string; runtimes?: any[]; lease?: any; sources?: string[] }> = [];
  link.on("message", (raw) => frames.push(JSON.parse(String(raw))));
  t.after(async () => {
    hub.stop();
    link.terminate();
    await new Promise((resolve) => setTimeout(resolve, 50));
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await db.close();
  });
  await until(() => frames.some((frame) => frame.type === "config"));

  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'One', 'one')`);
  await db.rows(`insert into runtimes (id, name, token, approval_state) values ('rt_link', 'rt_link', 'secret', 'approved')`);
  await queueRun(db, "run_link");
  const hello = {
    type: "hello",
    runtimeId: "rt_link",
    token: "secret",
    capabilities: { adapters: ["scripted"], models: [], cwdWorktrees: true, maxConcurrent: 2, protocol: 2, workspaces: ["shared"] },
  };
  // hello.ok goes out before `connected`, so the probe answer can trail it immediately.
  link.send(JSON.stringify({ type: "connected", conn: 1, runtimeId: "rt_link", approved: true, text: JSON.stringify(hello) }));
  link.send(JSON.stringify({ type: "message", conn: 1, text: JSON.stringify({ type: "workspace.probe", installId: "install_link" }) }));

  const answer = async (request: Record<string, unknown>) => {
    link.send(JSON.stringify(request));
    await until(() => frames.some((frame) => frame.type === request.type && frame.id === request.id));
    return frames.find((frame) => frame.type === request.type && frame.id === request.id)!;
  };
  await until(async () => (await answer({ type: "dispatch-state", id: frames.length + 1 })).runtimes?.[0]?.mode === "shared");
  assert.equal(frames.some((frame) => frame.type === "wake"), true);
  assert.deepEqual(frames.find((frame) => frame.type === "config")?.sources, ["workstream", "node", "planning", "design"]);
  assert.equal(frames.some((frame) => frame.type === "send" && JSON.parse(String(frame.text)).type === "lease"), false, "the hub no longer dispatches itself");

  const granted = await answer({
    type: "grant", id: 1000, conn: 1, runtimeId: "rt_link", source: "workstream", runId: "run_link",
    adapters: ["scripted"], transport: "shared", forgeWorkspace: false, fleet: { forge: false, mirror: true },
  });
  assert.equal(granted.lease?.type, "lease");
  assert.equal(granted.lease?.runId, "run_link");
  const again = await answer({
    type: "grant", id: 1001, conn: 1, runtimeId: "rt_link", source: "workstream", runId: "run_link",
    adapters: ["scripted"], transport: "shared", forgeWorkspace: false, fleet: { forge: false, mirror: true },
  });
  assert.equal(again.lease, null, "a leased run is no longer a candidate");
  assert.deepEqual((await answer({ type: "dispatch-state", id: 1002 })).runtimes, [{ runtimeId: "rt_link", conn: 1, mode: "shared", turns: 0 }]);
});
