import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import test from "node:test";
import { SEALED_BOX_ALGORITHM, type LeaseGitForgeWorkspace, type LeaseGitMirror } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import {
  CHECKOUT_PROVISIONER_SETTING,
  CheckoutLeases,
  LocalCheckoutProvisioner,
  registerCheckoutProvisioner,
  type CheckoutProvisioner,
  type CheckoutRequest,
  type VerifyRuntime,
} from "./checkout-provisioning";
import { CommandService } from "./commands";
import { setForges, type RepoProvider } from "./providers";
import { EventStore } from "./store";

const TIP = "a".repeat(40);

/** A real runtime key, so the forge credential can be sealed to it. */
function runtimeKey(): string {
  const spki = generateKeyPairSync("x25519").publicKey.export({ type: "spki", format: "der" });
  return `x25519:${spki.subarray(spki.length - 32).toString("base64url")}`;
}

/** A forge with a git credential for `forge.example`, until the test ends. */
function fakeForge(t: { after(fn: () => unknown): void }) {
  setForges([
    {
      id: "fake-forge",
      label: "Fake forge",
      remoteHostsContaining: ["forge.example"],
      gitEnv: async () => ({ FAKE_FORGE_TOKEN: "tok-123" }),
    } as unknown as RepoProvider,
  ]);
  t.after(() => setForges([]));
}

function runtime(id: string, overrides: Partial<VerifyRuntime> = {}): VerifyRuntime {
  return { runtimeId: id, name: `Computer ${id}`, transport: "git", forgeWorkspace: true, checkoutOnDemand: true, publicKey: "x25519:key", ...overrides };
}

function request(overrides: Partial<CheckoutRequest> = {}): CheckoutRequest {
  return {
    workstreamId: "ws1",
    branch: "agent/w",
    baseBranch: "main",
    mode: "forge",
    repo: { id: "repo1", remoteUrl: "https://github.com/acme/app.git" },
    recordedHead: TIP,
    mirrorBaseRef: null,
    lastRuntimeId: "rt_a",
    unpushed: null,
    names: { rt_a: "Laptop" },
    sharedPath: "/data/worktrees/ws1/home",
    ...overrides,
  };
}

type Db = Awaited<ReturnType<typeof openMemoryDb>>;

/** How many checkout leases a runtime holds. */
async function held(db: Db, runtimeId: string): Promise<number> {
  return Number((await db.one<{ n: number }>(`select count(*)::int as n from checkout_leases where runtime_id = $1`, [runtimeId]))?.n ?? 0);
}

/** The Verify activity row the Rust server answers `verify-status` from. */
async function activity(db: Db, workstreamId: string) {
  return db.one<{ state: string; detail: string | null }>(`select state, detail from verify_activity where workstream_id = $1`, [workstreamId]);
}

async function provisioner(t: { after(fn: () => unknown): void }, sealed: boolean) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  const leases = new CheckoutLeases(db);
  const sealedFor: Array<string | null> = [];
  const local = new LocalCheckoutProvisioner({
    leases,
    sealForgeAccess: async (_url, publicKey) => {
      sealedFor.push(publicKey);
      return sealed ? { v: 1 as const, alg: SEALED_BOX_ALGORITHM, ephemeralPublicKey: "x25519:e", ciphertext: "c" } : null;
    },
  });
  return { db, local, leases, sealedFor };
}

test("the computer that ran the work keeps running its Verify steps, with no lease", async (t) => {
  const { db, local } = await provisioner(t, true);
  const plan = await local.plan(request(), [runtime("rt_b"), runtime("rt_a")], 60_000);
  assert.ok(plan.ok);
  assert.equal(plan.runtimeId, "rt_a");
  assert.equal(plan.checkout, undefined);
  assert.equal(await held(db, "rt_a"), 0);
});

test("another computer prepares a forge checkout under a lease that carries the sealed credential and cannot renew it", async (t) => {
  const { db, local, sealedFor } = await provisioner(t, true);
  const plan = await local.plan(request(), [runtime("rt_b", { publicKey: "x25519:b" })], 60_000);
  assert.ok(plan.ok);
  assert.equal(plan.runtimeId, "rt_b");
  assert.equal(plan.runtimeName, "Computer rt_b");
  const checkout = plan.checkout!;
  assert.equal(checkout.expectedHead, TIP);
  assert.equal(checkout.ttlMs, 60_000);
  const git = checkout.git as LeaseGitForgeWorkspace;
  assert.equal(git.mode, "forge");
  assert.equal(git.expectedHead, TIP);
  assert.equal(git.forge.refreshUrl, undefined, "no way to renew the credential outside the lease");
  assert.deepEqual(sealedFor, ["x25519:b"], "sealed to the preparing computer's key only");
  assert.equal(await held(db, "rt_b"), 1);
  await plan.release();
  assert.equal(await held(db, "rt_b"), 0);
});

test("a mirror checkout is fetched from the control plane with a read-only token, and no forge credential is sealed", async (t) => {
  const { db, local, leases, sealedFor } = await provisioner(t, true);
  const plan = await local.plan(
    request({ mode: "mirror", mirrorBaseRef: "refs/remotes/origin/main" }),
    [runtime("rt_b", { forgeWorkspace: false })],
    60_000,
  );
  assert.ok(plan.ok && plan.checkout);
  const git = plan.checkout.git as LeaseGitMirror;
  assert.equal(git.url, "/api/git/repo1.git");
  assert.equal(git.headSha, TIP);
  assert.equal(git.forge, undefined);
  assert.deepEqual(sealedFor, []);
  const grant = await leases.authorizeGit(git.token, "repo1");
  assert.ok(grant);
  assert.equal(grant.readOnly, true);
  assert.deepEqual(grant.readRefs, ["refs/heads/agent/w", "refs/remotes/origin/main"]);
  assert.equal(await leases.authorizeGit(git.token, "other-repo"), null, "scoped to one repository");
  await db.exec(`update checkout_leases set expires_at = now() - interval '1 second'`);
  assert.equal(await leases.authorizeGit(git.token, "repo1"), null, "and to the lease's lifetime");
  await db.exec(`update checkout_leases set expires_at = now() + interval '1 minute'`);
  assert.ok(await leases.authorizeGit(git.token, "repo1"));
  await plan.release();
  assert.equal(await leases.authorizeGit(git.token, "repo1"), null, "and ends with the step");
});

test("each refusal is named: no credential, an older worker, unpushed commits elsewhere, no recorded tip, nobody online", async (t) => {
  const refusing = await provisioner(t, false);
  const noCredential = await refusing.local.plan(request(), [runtime("rt_b")], 60_000);
  assert.equal(noCredential.ok, false);
  if (!noCredential.ok) assert.equal(noCredential.state, "credential_unavailable");
  assert.equal(await held(refusing.db, "rt_b"), 0, "a refused credential ends its lease");

  const { db, local } = await provisioner(t, true);
  const older = await local.plan(request(), [runtime("rt_b", { checkoutOnDemand: false })], 60_000);
  assert.equal(older.ok, false);
  if (!older.ok) {
    assert.equal(older.state, "unsupported");
    assert.match(older.detail, /Laptop, which ran this work, is offline, and Computer rt_b runs an older worker/);
  }

  const unpushed = await local.plan(request({ unpushed: { runtimeId: "rt_a", sha: "b".repeat(40), refused: null } }), [runtime("rt_b")], 60_000);
  assert.equal(unpushed.ok, false);
  if (!unpushed.ok) {
    assert.equal(unpushed.state, "stale");
    assert.match(unpushed.detail, /Laptop holds commits .* \(bbbbbbb\)/);
  }
  // The computer holding them runs it.
  const holder = await local.plan(request({ unpushed: { runtimeId: "rt_a", sha: "b".repeat(40), refused: null } }), [runtime("rt_b"), runtime("rt_a")], 60_000);
  assert.ok(holder.ok && holder.runtimeId === "rt_a" && !holder.checkout);

  const notPushed = await local.plan(request({ recordedHead: null }), [runtime("rt_b")], 60_000);
  assert.equal(notPushed.ok, false);
  if (!notPushed.ok) assert.equal(notPushed.state, "no_checkout");

  const nobody = await local.plan(request(), [], 60_000);
  assert.equal(nobody.ok, false);
  if (!nobody.ok) assert.equal(nobody.state, "no_checkout");

  // A shared runtime never holds a forge branch.
  const sharedOnly = await local.plan(request({ lastRuntimeId: "rt_local" }), [runtime("rt_local", { transport: "shared" })], 60_000);
  assert.equal(sharedOnly.ok, false);
  if (!sharedOnly.ok) assert.equal(sharedOnly.state, "no_checkout");
  assert.equal(await held(db, "rt_b"), 0, "no refusal leaves a lease behind");
});

/** A workstream on the forge whose last run was on rt_a, and a hub with rt_b online. */
async function verifyFixture(t: { after(fn: () => unknown): void }, runtimes: VerifyRuntime[], answer: (input: any) => any) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug, configuration) values ('p1','P','p','{"playbook":{"test":"pnpm test"}}');
    insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo1','p1','app','/m','https://forge.example/acme/app.git');
    insert into workstreams (id, project_id, repo_id, title, branch, workspace_mode, head_sha, status)
      values ('ws1','p1','repo1','W','agent/w','forge','${TIP}','ready_for_review');
    insert into tasks (id, workstream_id, title) values ('t1','ws1','T');
    insert into runtimes (id, name, token) values ('rt_a','Laptop','x'), ('rt_b','Mac mini','x');
    insert into runs (id, task_id, workstream_id, adapter, runtime_id, status) values ('r1','t1','ws1','claude','rt_a','completed');
  `);
  const asked: any[] = [];
  const leases = new CheckoutLeases(db);
  const commands = new CommandService(db, new EventStore(db), { homePath: (id: string) => `/data/${id}/home` } as any, {} as any);
  commands.attachHub({
    cancelRun() {},
    installSandbox: async () => ({ ok: true, detail: "" }),
    refreshModels: async () => ({ ok: true, detail: "" }),
    installHarness: async () => ({ ok: true, detail: "" }),
    pushVault: async () => {},
    releaseWorkspaces: () => undefined,
    wake: () => undefined,
    checkoutLeases: leases,
    verifyRuntimes: async () => runtimes,
    execInWorkspace: async (input: any) => {
      asked.push(input);
      return answer(input);
    },
  } as any);
  return { db, commands, asked, leases };
}

test("the setting chooses the provisioner, so another kind of runtime needs no change at the Verify call site", async (t) => {
  const planned: CheckoutRequest[] = [];
  const microvm: CheckoutProvisioner = {
    kind: "microvm",
    async plan(req) {
      planned.push(req);
      return { ok: true, runtimeId: "vm_1", runtimeName: "MicroVM 1", workspace: "/vm/checkout", release: async () => undefined };
    },
  };
  const unregister = registerCheckoutProvisioner("microvm", () => microvm);
  const previous = process.env[CHECKOUT_PROVISIONER_SETTING];
  process.env[CHECKOUT_PROVISIONER_SETTING] = "microvm";
  t.after(() => {
    unregister();
    if (previous === undefined) delete process.env[CHECKOUT_PROVISIONER_SETTING];
    else process.env[CHECKOUT_PROVISIONER_SETTING] = previous;
  });
  const { commands, asked } = await verifyFixture(t, [], () => ({ ok: true, detail: "Finished successfully.", output: "ok", checkout: "existing" }));
  const result = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(planned[0]?.recordedHead, TIP);
  assert.equal(asked[0].runtimeId, "vm_1");
  assert.equal(asked[0].workspace, "/vm/checkout");
  assert.equal((result as any).result.runtimeName, "MicroVM 1");

  process.env[CHECKOUT_PROVISIONER_SETTING] = "nowhere";
  const unknown = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal(unknown.ok, false);
  assert.equal((unknown as any).result.state, "error");
  assert.match(String(unknown.error), /names "nowhere"/);
});

test("a step sent to a computer that never ran the work names it, reports progress, and ends its lease", async (t) => {
  const progress: string[] = [];
  let dbRef: Db | null = null;
  const settle = () => new Promise((resolve) => setTimeout(resolve, 50));
  const { db, commands, asked } = await verifyFixture(t, [runtime("rt_b", { name: "Mac mini", publicKey: runtimeKey() })], async (input) => {
    input.onProgress("Fetching agent/w: 40%");
    await settle();
    progress.push(JSON.stringify(await activity(dbRef!, "ws1")));
    input.onProgress(`Prepared agent/w at ${TIP.slice(0, 7)}`);
    await settle();
    progress.push(JSON.stringify(await activity(dbRef!, "ws1")));
    assert.equal(await held(dbRef!, "rt_b"), 1, "the lease is held while the step runs");
    return { ok: true, detail: "Finished successfully.", output: "12 passing", checkout: "prepared" };
  });
  dbRef = db;
  fakeForge(t);
  const result = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(asked[0].runtimeId, "rt_b");
  assert.equal(asked[0].checkout.expectedHead, TIP);
  assert.equal(asked[0].workspace, undefined);
  assert.ok(asked[0].checkout.git.forge.access, "the forge credential is sealed into the checkout lease");
  assert.doesNotMatch(JSON.stringify(asked[0].checkout), /tok-123/, "never in the clear");
  assert.deepEqual((result as any).result.state, "prepared");
  assert.equal((result as any).result.runtimeName, "Mac mini");
  assert.match(progress[0]!, /"state":"preparing".*Fetching agent\/w: 40%/);
  assert.match(progress[1]!, /"state":"running"/);
  assert.equal(await held(db, "rt_b"), 0, "the lease ended with the step");
  assert.equal(await activity(db, "ws1"), null, "and the activity with it");
});

test("a stale checkout, a busy workstream and a second request come back as their own states", async (t) => {
  fakeForge(t);
  let reply: any = { ok: false, detail: "agent/w on the forge is at bbbbbbb, but Autopilot recorded aaaaaaa", checkout: "stale" };
  let release: (() => void) | null = null;
  const gate = new Promise<void>((resolve) => (release = resolve));
  let hold = false;
  const { db, commands } = await verifyFixture(t, [runtime("rt_b", { publicKey: runtimeKey() })], async () => {
    if (hold) await gate;
    return reply;
  });
  const stale = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal(stale.ok, false);
  assert.equal((stale as any).result.state, "stale");
  assert.equal((stale as any).result.runtimeName, "Computer rt_b");

  reply = { ok: false, detail: "A run on this computer is working in this workstream's checkout", checkout: "busy" };
  const busy = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal((busy as any).result.state, "skipped");

  // A second request while one runs is skipped, not queued behind it.
  hold = true;
  reply = { ok: true, detail: "Finished successfully.", checkout: "prepared" };
  const first = commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  await new Promise((resolve) => setTimeout(resolve, 20));
  const second = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal((second as any).result.state, "skipped");
  release!();
  assert.equal((await first).ok, true);

  // While an agent works on it, nothing runs.
  hold = false;
  await db.exec(`update runs set status = 'running' where id = 'r1'`);
  const working = await commands.execute({ type: "workstream.verify", payload: { workstreamId: "ws1", action: "test" } } as any);
  assert.equal((working as any).result.state, "skipped");
  assert.match(String(working.error), /agent is working/);
});
