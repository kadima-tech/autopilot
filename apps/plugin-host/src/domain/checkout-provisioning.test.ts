import assert from "node:assert/strict";
import test from "node:test";
import { SEALED_BOX_ALGORITHM, type LeaseGitForgeWorkspace, type LeaseGitMirror } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import {
  CheckoutLeases,
  LocalCheckoutProvisioner,
  type CheckoutRequest,
  type VerifyRuntime,
} from "./checkout-provisioning";

const TIP = "a".repeat(40);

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
