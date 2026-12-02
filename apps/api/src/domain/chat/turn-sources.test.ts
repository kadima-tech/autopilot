import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../../db";
import { openMemoryDb, seedAccounts } from "../../db/testing";
import { CommandService } from "../commands";
import { DesignAgentService } from "../design-agent";
import { StaleLeaseError } from "../lease-fence";
import { PlanningService } from "../planning";
import type { RepoManager } from "../repo-manager";
import { EventStore } from "../store";
import { DesignTurnSource } from "./sources/design";
import { PlanningTurnSource } from "./sources/planning";
import { WorkstreamTurnSource } from "./sources/workstream";
import { claimFairly, type LeaseGrant, type TurnSource } from "./turn-source";
import { generateKeyPairSync } from "node:crypto";
import { createVaultKey, encryptHarnessCredential, runtimeFingerprint, sealVaultKeyForRecipient, wrapVaultKeyForRecovery, createRecoveryKey } from "@autopilot/contracts";
import { saveCredential, saveVault } from "../harness-credentials";

/* ------------------------------------------------------------------ */
/* claimFairly                                                         */
/* ------------------------------------------------------------------ */

function fakeSource(surface: TurnSource["surface"], queue: string[], fail = false): TurnSource {
  return {
    surface,
    handles: surface === "node" ? [] : [surface],
    activeTotal: () => 0,
    activeForRuntime: () => 0,
    async claimNext() {
      if (fail) throw new Error(`${surface} is broken`);
      const runId = queue.shift();
      return runId ? ({ type: "lease", runId } as LeaseGrant) : null;
    },
    onHeartbeat: async () => {},
    onEvent: async () => {},
    onComplete: async () => null,
    expire: async () => [],
    recover: async () => 0,
    cancel: async () => null,
  };
}

async function drain(sources: TurnSource[], grants: number) {
  const order: string[] = [];
  let cursor = 0;
  for (let i = 0; i < grants; i += 1) {
    const claim = await claimFairly(sources, cursor, "rt", []);
    if (!claim) break;
    cursor = claim.cursor;
    order.push(claim.lease.runId);
  }
  return order;
}

test("claimFairly rotates sources so a source with work waits at most one grant per other source", async () => {
  const busy = Array.from({ length: 50 }, (_, i) => `ws${i}`);
  const order = await drain(
    [fakeSource("workstream", busy), fakeSource("planning", ["pm0", "pm1"]), fakeSource("design", ["d0"])],
    8,
  );
  assert.deepEqual(order, ["ws0", "pm0", "d0", "ws1", "pm1", "ws2", "ws3", "ws4"]);
});

test("for any queue sizes, every queued turn is granted within (sources × its position) grants", async () => {
  for (const [a, b, c] of [[0, 3, 9], [20, 1, 0], [5, 5, 5], [1, 0, 30]] as const) {
    const queues = [a, b, c].map((n, s) => Array.from({ length: n }, (_, i) => `${s}:${i}`));
    const order = await drain(
      [fakeSource("workstream", [...queues[0]!]), fakeSource("planning", [...queues[1]!]), fakeSource("design", [...queues[2]!])],
      a + b + c + 1,
    );
    assert.equal(order.length, a + b + c, "everything is granted");
    for (const queue of queues) {
      queue.forEach((runId, position) => {
        assert.ok(order.indexOf(runId) < 3 * (position + 1), `${runId} granted at ${order.indexOf(runId)} (${a},${b},${c})`);
      });
    }
  }
});

test("a source that throws is skipped and the others still grant", async () => {
  const errors: string[] = [];
  const claim = await claimFairly(
    [fakeSource("workstream", [], true), fakeSource("planning", ["pm0"])],
    0,
    "rt",
    [],
    (source) => errors.push(source.surface),
  );
  assert.equal(claim?.lease.runId, "pm0");
  assert.deepEqual(errors, ["workstream"]);
});

/* ------------------------------------------------------------------ */
/* Per-surface sources                                                 */
/* ------------------------------------------------------------------ */

interface Fixture {
  db: Db;
  store: EventStore;
  planning: PlanningService;
  design: DesignAgentService;
  completed: string[];
}

async function fixture(t: { after: (fn: () => Promise<void>) => void }): Promise<Fixture> {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  const store = new EventStore(db);
  const planning = new PlanningService(db, store, new CommandService(db, store, {} as any, {} as any), "/tmp/autopilot-source-tests", "http://127.0.0.1:0");
  const design = new DesignAgentService(db, store, "/tmp/autopilot-source-tests");
  await db.rows(`insert into projects (id, name, slug) values ('proj_1', 'One', 'one')`);
  return { db, store, planning, design, completed: [] };
}

const stale = (err: unknown) => err instanceof StaleLeaseError;

test("planning source: claim, fenced event, complete, cancel, expire and recover", async (t) => {
  const f = await fixture(t);
  const source = new PlanningTurnSource(f.db, f.planning);
  const conversation = await f.planning.create("proj_1");
  const queue = async (key: string) =>
    f.db.rows(
      `insert into chat_turns (id, surface, chat_id, conversation_id, request_key, adapter, model) values ($1, 'planning', $2, $2, $1, 'codex', 'm')`,
      [key, conversation.id],
    );

  await queue("pt1");
  assert.equal(await source.claimNext("rt", ["claude"]), null, "an adapter the runtime lacks is not claimed");
  const lease = (await source.claimNext("rt", ["codex"]))!;
  assert.equal(lease.runId, "pt1");
  assert.equal(source.activeForRuntime("rt"), 1);
  const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
  await assert.rejects(source.onEvent("rt", { ...fence, epoch: lease.epoch + 1, event: { type: "agent.message", payload: { text: "x" } } }), stale);
  await assert.rejects(source.onHeartbeat("other", fence), stale);
  await source.onEvent("rt", { ...fence, event: { type: "agent.message", payload: { text: "Hi" } } });
  assert.deepEqual(await source.onComplete("rt", { ...fence, status: "completed", summary: "Hi" }), { surface: "planning", id: conversation.id });
  assert.equal(source.activeForRuntime("rt"), 0);
  await assert.rejects(source.onComplete("rt", { ...fence, status: "completed" }), stale, "a completed turn is fenced");

  await queue("pt2");
  const second = (await source.claimNext("rt", ["codex"]))!;
  assert.deepEqual(await source.cancel(second.runId), { runtimeId: "rt", released: true });
  assert.equal((await f.db.one(`select status, error from chat_turns where id = 'pt2'`))?.status, "cancelled");
  assert.equal(await source.cancel(second.runId), null, "cancelling twice is a no-op");

  await queue("pt3");
  await source.claimNext("rt", ["codex"]);
  await f.db.rows(`update chat_turns set expires_at = now() - interval '1 second' where id = 'pt3'`);
  assert.deepEqual(await source.expire(), [{ runtimeId: "rt", ref: { surface: "planning", id: conversation.id } }]);
  assert.equal((await f.db.one(`select status from chat_turns where id = 'pt3'`))?.status, "failed");

  await queue("pt4");
  await source.claimNext("rt", ["codex"]);
  assert.equal(await source.recover(), 1);
  const recovered = await f.db.one<{ status: string; error: string }>(`select status, error from chat_turns where id = 'pt4'`);
  assert.equal(recovered?.status, "failed");
  assert.match(recovered?.error ?? "", /platform restart/);
});

test("breakout turns are leased by the planning source with their own surface", async (t) => {
  const f = await fixture(t);
  const source = new PlanningTurnSource(f.db, f.planning);
  const pm = await f.planning.create("proj_1");
  const breakout = await f.planning.openBreakout(pm.id, { title: "Spike", problem: "Is it fast?" });
  await f.db.rows(
    `insert into chat_turns (id, surface, chat_id, conversation_id, request_key, adapter, model) values ('bt1', 'breakout', $1, $1, 'k', 'codex', 'm')`,
    [breakout.conversationId],
  );
  const lease = (await source.claimNext("rt", ["codex"]))!;
  assert.equal(lease.chat?.surface, "breakout");
  const ref = await source.onComplete("rt", { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch, status: "completed" });
  assert.deepEqual(ref, { surface: "breakout", id: breakout.conversationId });
});

test("design source: claim, fenced complete with output, cancel, expire and recover", async (t) => {
  const f = await fixture(t);
  const source = new DesignTurnSource(f.db, f.design);
  await f.db.rows(`insert into design_reviews (id, project_id, title, brief, mode) values ('dr1', 'proj_1', 'Checkout', 'Brief', 'annotated-spec')`);
  const queue = (id: string) =>
    f.db.rows(
      `insert into chat_turns (id, surface, chat_id, review_id, adapter, data) values ($1, 'design', 'dr1', 'dr1', 'claude', jsonb_build_object('stage', 'brief', 'request', '{"objective":"o"}'::jsonb))`,
      [id],
    );

  await queue("d1");
  const lease = (await source.claimNext("rt", ["claude"]))!;
  assert.equal(lease.chat?.surface, "design");
  const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
  await assert.rejects(source.onComplete("other", { ...fence, status: "failed" }), stale);
  await source.onEvent("rt", { ...fence, event: { type: "run.progress", payload: { message: "Drafting" } } });
  assert.equal((await f.db.one(`select progress from chat_turns where id = 'd1'`))?.progress, "Drafting");
  assert.deepEqual(await source.onComplete("rt", { ...fence, status: "failed", error: "stopped", output: null }), { surface: "design", id: "dr1" });
  assert.equal((await f.db.one(`select status from chat_turns where id = 'd1'`))?.status, "failed");

  await queue("d2");
  await source.claimNext("rt", ["claude"]);
  assert.deepEqual(await source.cancel("d2"), { runtimeId: "rt", released: true });
  assert.equal((await f.db.one(`select status from chat_turns where id = 'd2'`))?.status, "cancelled");

  await queue("d3");
  await source.claimNext("rt", ["claude"]);
  await f.db.rows(`update chat_turns set expires_at = now() - interval '1 second' where id = 'd3'`);
  assert.deepEqual(await source.expire(), [{ runtimeId: "rt", ref: { surface: "design", id: "dr1" } }]);
  assert.equal((await f.db.one(`select status from chat_turns where id = 'd3'`))?.status, "failed");

  await queue("d4");
  await source.claimNext("rt", ["claude"]);
  assert.equal(await source.recover(), 1);
  assert.equal((await f.db.one(`select status from chat_turns where id = 'd4'`))?.status, "failed");
});

test("workstream source: one run per workstream, in-memory fence, cancel waits for the worker, expiry resumes", async (t) => {
  const f = await fixture(t);
  const commands = {
    completeRun: async (runId: string, status: string) => {
      f.completed.push(runId);
      await f.db.rows(`update runs set status = $2, finished_at = now() where id = $1`, [runId, status]);
    },
  } as unknown as CommandService;
  const source = new WorkstreamTurnSource(f.db, f.store, commands, {} as RepoManager, "http://127.0.0.1:0");
  const queue = async (id: string, workstreamId: string) => {
    await f.db.rows(`insert into workstreams (id, project_id, title, branch) values ($1, 'proj_1', $1, $1) on conflict (id) do nothing`, [workstreamId]);
    await f.db.rows(`insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')`, [`task_${id}`, workstreamId]);
    await f.db.rows(`insert into runs (id, task_id, workstream_id, adapter, status) values ($1, $2, $3, 'scripted', 'queued')`, [id, `task_${id}`, workstreamId]);
  };

  await queue("r1", "ws1");
  await queue("r2", "ws1");
  await queue("r3", "ws2");
  const first = (await source.claimNext("rt", ["scripted"]))!;
  const second = (await source.claimNext("rt", ["scripted"]))!;
  assert.deepEqual([first.runId, second.runId], ["r1", "r3"], "r2 waits for r1 on the same workstream");
  assert.equal(await source.claimNext("rt", ["scripted"]), null);

  const fence = { runId: first.runId, leaseId: first.leaseId, epoch: first.epoch };
  await assert.rejects(source.onHeartbeat("rt", { ...fence, epoch: 99 }), stale);
  await source.onEvent("rt", { ...fence, event: { type: "run.progress", payload: { message: "working" } } });
  assert.deepEqual(await source.onComplete("rt", { ...fence, status: "completed" }), { surface: "workstream", id: "ws1" });
  assert.deepEqual(f.completed, ["r1"]);

  assert.deepEqual(await source.cancel("r3"), { runtimeId: "rt", released: false });
  assert.equal(await source.holder("r3"), "rt", "the lease stays until the worker reports the cancellation");

  const third = (await source.claimNext("rt", ["scripted"]))!;
  assert.equal(third.runId, "r2");
  await source.expireNow("r2");
  assert.deepEqual(await source.expire(), [{ runtimeId: "rt", ref: { surface: "workstream", id: "ws1" } }]);
  assert.equal((await f.db.one(`select status from runs where id = 'r2'`))?.status, "recovering");
  assert.deepEqual(
    (await f.db.rows<{ type: string }>(`select type from events where run_id = 'r2' order by seq`)).map((event) => event.type),
    ["run.leased", "run.interrupted"],
  );
});

test("workstream source: a run resumes only a session the claiming runtime recorded", async (t) => {
  const f = await fixture(t);
  const source = new WorkstreamTurnSource(f.db, f.store, {} as CommandService, {} as RepoManager, "http://127.0.0.1:0");
  await f.db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws1', 'proj_1', 'ws1', 'ws1')`);
  await f.db.rows(`insert into tasks (id, workstream_id, title) values ('task_1', 'ws1', 'Task')`);
  await f.db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status) values
       ('r_here', 'task_1', 'ws1', 'scripted', 'completed'),
       ('r_elsewhere', 'task_1', 'ws1', 'scripted', 'completed'),
       ('r_next', 'task_1', 'ws1', 'scripted', 'queued')`,
  );
  await f.db.rows(
    `insert into leases (id, run_id, runtime_id, epoch, expires_at, status) values
       ('l_here', 'r_here', 'rt', 1, now(), 'completed'),
       ('l_elsewhere', 'r_elsewhere', 'rt_other', 1, now(), 'completed')`,
  );
  await f.db.rows(
    `insert into sessions (id, run_id, harness_session_id, resumable, created_at) values
       ('s_here', 'r_here', 'session-here', true, now() - interval '1 hour'),
       ('s_elsewhere', 'r_elsewhere', 'session-elsewhere', true, now())`,
  );

  const lease = (await source.claimNext("rt", ["scripted"]))!;
  assert.equal(lease.runId, "r_next");
  assert.equal(lease.resumeSessionId, "session-here", "the newer session lives on another computer");
});

test("workstream source: a run's profile reaches the worker with its source directory", async (t) => {
  const f = await fixture(t);
  const source = new WorkstreamTurnSource(f.db, f.store, {} as CommandService, {} as RepoManager, "http://127.0.0.1:0");
  await f.db.rows(
    `insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config)
     values ('prof_work', 'scripted', 'work', '/Users/me/.claude-work', 'CLAUDE_CONFIG_DIR', '{"files":{"settings.json":"{}"}}'::jsonb)`,
  );
  await f.db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws1', 'proj_1', 'ws1', 'ws1')`);
  await f.db.rows(`insert into tasks (id, workstream_id, title) values ('task_r1', 'ws1', 'Task')`);
  await f.db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status, profile_id) values ('r1', 'task_r1', 'ws1', 'scripted', 'queued', 'prof_work')`,
  );

  const lease = (await source.claimNext("rt", ["scripted"]))!;
  assert.equal(lease.type, "lease");
  const profile = (lease as unknown as { profile: Record<string, unknown> | null }).profile;
  assert.equal(profile?.sourcePath, "/Users/me/.claude-work");
  assert.equal(profile?.configDirEnv, "CLAUDE_CONFIG_DIR");
  assert.deepEqual(profile?.files, { "settings.json": "{}" });
});

async function credentialFixture(t: { after: (fn: () => Promise<void>) => void }) {
  const f = await fixture(t);
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  const spki = publicKey.export({ type: "spki", format: "der" });
  const wire = `x25519:${spki.subarray(spki.length - 32).toString("base64url")}`;
  const fingerprint = runtimeFingerprint(wire)!;
  await f.db.rows(
    `insert into runtimes (id, name, token, status, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ('rt_c','Credential runtime','token','online',$1,$2,'approved',false)`,
    [wire, fingerprint],
  );
  await f.db.rows(
    `insert into harness_profiles (id, harness_id, name, config, settings)
     values ('prof_cred','claude','Credential profile','{"files":{}}'::jsonb,'{}'::jsonb)`,
  );
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  const envelope = await sealVaultKeyForRecipient(vaultKey, wire);
  assert.equal(
    (await saveVault(f.db, {
      recoveryWrap,
      recipients: [{ kind: "runtime", id: "rt_c", fingerprint, envelope }],
    })).ok,
    true,
  );
  const plaintext = "sk-ant-oat01-turn-source-secret";
  const ciphertext = await encryptHarnessCredential(vaultKey, plaintext);
  assert.equal(
    (await saveCredential(f.db, { profileId: "prof_cred", kind: "claude_code_oauth_token", ciphertext })).ok,
    true,
  );
  return { ...f, plaintext, ciphertext, fingerprint };
}

async function queueCredentialRun(db: Db, id: string, workstreamId: string) {
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ($1,'proj_1',$1,$1)`, [workstreamId]);
  await db.rows(`insert into tasks (id, workstream_id, title) values ($1,$2,'Task')`, [`task_${id}`, workstreamId]);
  await db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status, profile_id)
     values ($1,$2,$3,'claude','queued','prof_cred')`,
    [id, `task_${id}`, workstreamId],
  );
}

test("a credential lease carries ciphertext and is never offered to an unwrapped runtime", async (t) => {
  const f = await credentialFixture(t);
  const source = new WorkstreamTurnSource(f.db, f.store, {} as CommandService, {} as RepoManager, "http://127.0.0.1:0");
  await queueCredentialRun(f.db, "r1", "ws1");

  const lease = (await source.claimNext("rt_c", ["claude"]))!;
  assert.equal(lease.credential?.envVar, "CLAUDE_CODE_OAUTH_TOKEN");
  assert.deepEqual(lease.credential?.ciphertext, f.ciphertext);
  assert.equal(JSON.stringify(lease).includes(f.plaintext), false);
  assert.equal(JSON.stringify(lease).includes("vaultKey"), false);

  const other = generateKeyPairSync("x25519");
  const otherSpki = other.publicKey.export({ type: "spki", format: "der" });
  const otherWire = `x25519:${otherSpki.subarray(otherSpki.length - 32).toString("base64url")}`;
  await f.db.rows(
    `insert into runtimes (id, name, token, status, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ('rt_no_wrap','No wrap','t2','online',$1,$2,'approved',false)`,
    [otherWire, runtimeFingerprint(otherWire)],
  );
  await queueCredentialRun(f.db, "r2", "ws2");
  assert.equal(await source.claimNext("rt_no_wrap", ["claude"]), null);
  assert.equal((await f.db.one<{ status: string }>(`select status from runs where id='r2'`))?.status, "queued");
});

test("an account is not a limit: its runs are leased side by side", async (t) => {
  const f = await credentialFixture(t);
  const source = new WorkstreamTurnSource(f.db, f.store, {} as CommandService, {} as RepoManager, "http://127.0.0.1:0");
  await queueCredentialRun(f.db, "r1", "ws1");
  await queueCredentialRun(f.db, "r2", "ws2");

  const first = (await source.claimNext("rt_c", ["claude"]))!;
  const second = (await source.claimNext("rt_c", ["claude"]))!;
  assert.deepEqual([first.runId, second.runId], ["r1", "r2"]);
  assert.equal(second.credential?.envVar, "CLAUDE_CODE_OAUTH_TOKEN");
});

test("concurrent claims on one account never hand out the same run twice", async (t) => {
  const f = await credentialFixture(t);
  const source = new WorkstreamTurnSource(f.db, f.store, {} as CommandService, {} as RepoManager, "http://127.0.0.1:0");
  await queueCredentialRun(f.db, "r1", "ws1");
  await queueCredentialRun(f.db, "r2", "ws2");

  const granted = (await Promise.all([source.claimNext("rt_c", ["claude"]), source.claimNext("rt_c", ["claude"])]))
    .filter(Boolean)
    .map((lease) => lease!.runId);
  assert.equal(new Set(granted).size, granted.length, "no run is leased twice");
  assert.ok(granted.length >= 1);
  assert.equal(
    (await f.db.rows<{ status: string }>(`select status from runs where status = 'leased'`)).length,
    granted.length,
  );
});
