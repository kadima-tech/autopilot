import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { accessEnvironmentKey, createVaultKey, encryptHarnessCredential, type AccessSetupStep } from "@autopilot/contracts";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import { verifySetup, type AccessContext } from "./access-grants";
import { loadGrantRow, mapGrant } from "./access-grant-store";
import { projectAccessInventory } from "./access-inventory";
import { rotateVault } from "./harness-credentials";
import { project } from "./projector";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";
import { openMemoryDb } from "../db/testing";

const PROD = "Acme / storefront / Production";
const STAGING = "Acme / storefront / Staging";

const RECOVERY = {
  v: 1,
  alg: "hkdf-sha256+xchacha20poly1305-ietf",
  salt: Buffer.alloc(16).toString("base64url"),
  nonce: Buffer.alloc(24).toString("base64url"),
  ciphertext: Buffer.from("wrap").toString("base64url"),
};

async function fixture(t: { after(fn: () => Promise<void>): void }, options: { autoApprove?: boolean } = {}) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(
    `insert into projects (id, name, slug, configuration) values ('proj_1','Autopilot','autopilot',$1::jsonb)`,
    [JSON.stringify(options.autoApprove ? { autoApproveTools: true } : {})],
  );
  await db.rows(
    `insert into workstreams (id, project_id, title, status, branch, base_branch)
     values ('ws_1','proj_1','Check readiness','running','agent/check','main')`,
  );
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task_1','ws_1','Check')`);
  await db.rows(
    `insert into credential_vaults (id, recovery_wrap) values ('vault_install',$1::jsonb)`,
    [JSON.stringify(RECOVERY)],
  );
  await db.rows(
    `insert into runtimes (id, name, host, os, arch, token, status, public_key, fingerprint, approval_state)
     values ('rt_1','Worker','host','darwin','arm64','token','online','x25519:key','fp-1','approved')`,
  );
  await db.rows(
    `insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope)
     values ('vault_install','runtime','rt_1','fp-1','{}'::jsonb)`,
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, new RepoManager(path.join(os.tmpdir(), "autopilot-access")), {} as AppUpdater);
  const vaultKey = await createVaultKey();

  /** A run on the workstream; a later run is a new row. */
  let n = 0;
  const startRun = async () => {
    n += 1;
    await db.rows(`insert into runs (id, task_id, workstream_id, status, adapter) values ($1,'task_1','ws_1','running','claude')`, [`run_${n}`]);
    return { runId: `run_${n}` };
  };
  const decide = (approvalId: string, decision: "approved" | "denied", extra: Record<string, unknown> = {}) =>
    commands.execute({ type: "approval.resolve", payload: { approvalId, decision, ...extra } });
  const ctx = { db, store };
  const projection = async () => project(await store.forWorkstream("ws_1"));
  const pendingApprovals = async (action: string) =>
    db.rows<{ id: string; scope: any }>(`select id, scope from approvals where action = $1 and status = 'pending'`, [action]);
  /** An approval on the run, as the Rust server's access tools store it. */
  const ask = async (run: { runId: string }, action: string, scope: Record<string, unknown>) => {
    n += 1;
    const approvalId = `apv_${action}_${n}`;
    await db.rows(
      `insert into approvals (id, workstream_id, task_id, run_id, action, scope, status) values ($1,'ws_1','task_1',$2,$3,$4::jsonb,'pending')`,
      [approvalId, run.runId, action, JSON.stringify(scope)],
    );
    const payload = { approvalId, runId: run.runId, action, title: action, detail: action, severity: "normal" as const, scope };
    await store.append("ws_1", [{ type: "approval.requested", payload }], "worker");
    return approvalId;
  };
  /** The agent's identity proposal (`autopilot access propose`), as the Rust server stores it. */
  const propose = async (run: { runId: string }, environment = PROD, identity = "autopilot-storefront-production-readiness") => {
    n += 1;
    const id = `gnt_${n}`;
    const setup: AccessSetupStep[] = [
      { id: "step_1", owner: "Repository maintainer", text: "Review and merge the access configuration PR.", kind: "manual", done: false },
      { id: "credential", owner: "Environment administrator", text: "Store the issued agent credential for this environment in the vault.", kind: "credential", done: false },
    ];
    await db.rows(
      `insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup_mode, setup)
       values ($1,'proj_1',$2,$3,'cloud project',$4,'awaiting_identity','both',$5::jsonb)`,
      [id, environment, accessEnvironmentKey(environment), identity, JSON.stringify(setup)],
    );
    const grant = mapGrant((await loadGrantRow(db, id))!);
    const approvalId = await ask(run, "access_identity", {
      grantId: id,
      environment,
      identity,
      approveLabel: "Approve agent identity",
      declineLabel: "Decline identity",
      alwaysAsk: true,
      explanation: "Set up this agent identity.",
    });
    return { grant, approvalId };
  };
  /** One write asked through a grant (`autopilot access write`). */
  const askWrite = (run: { runId: string }, grantId: string, target: string, operation: string) =>
    ask(run, "access_write", {
      grantId,
      environment: PROD,
      identity: "autopilot-storefront-production-readiness",
      target,
      operation,
      approveLabel: "Approve one write",
      declineLabel: "Decline write",
      alwaysAsk: true,
    });
  const issueCredential = async (grantId: string) =>
    finishSteps(ctx, grantId, (step) => step.kind === "credential", await encryptHarnessCredential(vaultKey, "issued-agent-credential"));
  return { db, commands, ctx, startRun, decide, projection, pendingApprovals, ask, propose, askWrite, issueCredential, vaultKey };
}

/**
 * Marks setup steps done (and stores the credential) in SQL, as the Rust
 * server's setup routes write them, then settles the grant with `verifySetup`.
 */
async function finishSteps(ctx: AccessContext, grantId: string, done: (step: AccessSetupStep) => boolean, ciphertext?: unknown) {
  const grant = mapGrant((await loadGrantRow(ctx.db, grantId))!);
  if (ciphertext) {
    await ctx.db.rows(`update access_grants set ciphertext = $2::jsonb, vault_id = 'vault_install' where id = $1`, [grantId, JSON.stringify(ciphertext)]);
  }
  const steps = grant.setup.map((step) => (done(step) ? { ...step, done: true } : step));
  await ctx.db.rows(`update access_grants set setup = $2::jsonb where id = $1`, [grantId, JSON.stringify(steps)]);
  return verifySetup(ctx, grantId);
}

/** Propose, approve and finish setup, leaving a retained grant. */
async function readyGrant(f: Awaited<ReturnType<typeof fixture>>, environment = PROD, identity?: string) {
  const run = await f.startRun();
  const { grant, approvalId } = await f.propose(run, environment, identity);
  assert.equal((await f.decide(approvalId, "approved")).ok, true);
  await finishSteps(f.ctx, grant.id, (step) => step.id === "step_1");
  const stored = await f.issueCredential(grant.id);
  assert.equal(stored.ok, true);
  assert.equal(stored.ok && stored.grant.state, "ready");
  return grant.id as string;
}

test("a proposal waits for the user even with auto-approve on", async (t) => {
  const f = await fixture(t, { autoApprove: true });
  const run = await f.startRun();
  const { approvalId } = await f.propose(run);
  assert.equal((await f.projection()).attentions.length, 1);

  // Auto-approve cannot cover it, nor can "always allow" or switching auto-approve on from it.
  assert.equal((await f.decide(approvalId, "approved", { remember: true })).ok, false);
  assert.equal((await f.decide(approvalId, "approved", { autoApprove: true })).ok, false);
  assert.equal((await f.pendingApprovals("access_identity")).length, 1);
  assert.equal((await f.db.rows(`select id from access_grants where state = 'awaiting_identity'`)).length, 1);
});

test("approving the identity records who approved it, and Verify setup waits for the exact remaining step", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant, approvalId } = await f.propose(run);
  assert.equal((await f.decide(approvalId, "approved")).ok, true);

  const [row] = await f.db.rows<any>(`select * from access_grants where id = $1`, [grant.id]);
  assert.equal(row.state, "setup_pending");
  assert.equal(row.approved_by, "local-user");
  const audit = await f.db.rows<any>(`select detail from settings_audit where action = 'access.identity.approve'`);
  assert.equal(audit.length, 1);
  const detail = typeof audit[0].detail === "string" ? JSON.parse(audit[0].detail) : audit[0].detail;
  assert.equal(detail.environment, PROD);
  assert.equal(detail.identity, "autopilot-storefront-production-readiness");

  // The approval left a needs-you card naming the exact step; clicking it cannot satisfy it.
  const [followup] = await f.pendingApprovals("access_followup");
  assert.equal(followup!.scope.next, "verify_setup");
  assert.equal(followup!.scope.declineLabel, null);
  const early = await f.decide(followup!.id, "approved");
  assert.equal(early.ok, false);
  assert.match(early.error ?? "", /Remaining: Repository maintainer/);
  assert.equal((await f.decide(followup!.id, "denied")).ok, false);
});

test("declining the identity leaves the run needing you, and a fresh review reopens the same grant", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant, approvalId } = await f.propose(run);
  assert.equal((await f.decide(approvalId, "denied")).ok, true);
  const [row] = await f.db.rows<any>(`select state from access_grants where id = $1`, [grant.id]);
  assert.equal(row.state, "declined");
  const [followup] = await f.pendingApprovals("access_followup");
  assert.equal(followup!.scope.next, "reconsider_identity");
  assert.equal((await f.projection()).attentions.length, 1);

  assert.equal((await f.decide(followup!.id, "approved")).ok, true);
  const [reopened] = await f.pendingApprovals("access_identity");
  assert.equal(reopened!.scope.grantId, grant.id);
  const [again] = await f.db.rows<any>(`select state from access_grants where id = $1`, [grant.id]);
  assert.equal(again.state, "awaiting_identity");
});

test("a write is approved only by an explicit decision, never by auto-approve or always-allow", async (t) => {
  const f = await fixture(t, { autoApprove: true });
  const grantId = await readyGrant(f);
  const run = await f.startRun();
  const approvalId = await f.askWrite(run, grantId, "readiness/access-proof", "Set the proof marker to verified");

  assert.equal((await f.decide(approvalId, "approved", { autoApprove: true })).ok, false);
  assert.equal((await f.decide(approvalId, "approved", { remember: true })).ok, false);
  assert.equal((await f.decide(approvalId, "approved")).ok, true);
  const [row] = await f.db.rows<any>(`select status from approvals where id = $1`, [approvalId]);
  assert.equal(row.status, "approved");
});

test("a declined write stays unperformed with the run needing you, and a fresh review asks again", async (t) => {
  const f = await fixture(t);
  const grantId = await readyGrant(f);
  const run = await f.startRun();
  const approvalId = await f.askWrite(run, grantId, "readiness/access-proof", "Set marker");
  assert.equal((await f.decide(approvalId, "denied", { note: "not now" })).ok, true);

  const [followup] = await f.pendingApprovals("access_followup");
  assert.equal(followup!.scope.next, "reconsider_write");
  assert.equal((await f.projection()).attentions.length, 1);
  // Declining a write never touches the retained read.
  const [grant] = await f.db.rows<any>(`select state from access_grants where id = $1`, [grantId]);
  assert.equal(grant.state, "ready");

  assert.equal((await f.decide(followup!.id, "approved")).ok, true);
  const [fresh] = await f.pendingApprovals("access_write");
  assert.notEqual(fresh!.id, approvalId);
  assert.equal(fresh!.scope.target, "readiness/access-proof");
});

test("setup is not verified before the identity is approved", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant } = await f.propose(run);
  assert.equal((await verifySetup(f.ctx, grant.id)).ok, false);
});

test("vault rotation must re-encrypt environment credentials too", async (t) => {
  const f = await fixture(t);
  const grantId = await readyGrant(f);
  const base = { recoveryWrap: RECOVERY, recipients: [], credentials: [] };
  const missing = await rotateVault(f.db, base);
  assert.equal(missing.ok, false);
  assert.match(missing.ok ? "" : missing.error, /environment access credential/);

  const fresh = await createVaultKey();
  const rotated = await encryptHarnessCredential(fresh, "issued-agent-credential");
  const done = await rotateVault(f.db, { ...base, accessGrants: [{ id: grantId, ciphertext: rotated }] });
  assert.equal(done.ok, true, done.ok ? "" : done.error);
  const [row] = await f.db.rows<any>(`select ciphertext from access_grants where id = $1`, [grantId]);
  const stored = typeof row.ciphertext === "string" ? JSON.parse(row.ciphertext) : row.ciphertext;
  assert.equal(stored.ciphertext, rotated.ciphertext);
});

test("the inventory lists every grant with its pending request and the writes approved through it", async (t) => {
  const f = await fixture(t);
  const pendingRun = await f.startRun();
  const { approvalId: pending } = await f.propose(pendingRun, STAGING, "autopilot-staging");
  const grantId = await readyGrant(f);
  const run = await f.startRun();
  const write = await f.askWrite(run, grantId, "preview-worker", "Restart preview worker");
  assert.equal((await f.decide(write, "approved")).ok, true);

  const entries = await projectAccessInventory(f.db, "proj_1");
  const ready = entries.find((entry) => entry.id === grantId)!;
  assert.equal(ready.projectName, "Autopilot");
  assert.equal(ready.state, "ready");
  assert.equal(ready.source, "Check readiness");
  assert.equal(ready.pendingApprovalId, null);
  assert.deepEqual(ready.writes.map((w) => w.operation), ["Restart preview worker"]);
  const waiting = entries.find((entry) => entry.environment === STAGING)!;
  assert.equal(waiting.state, "awaiting_identity");
  assert.equal(waiting.pendingApprovalId, pending);
  assert.deepEqual(waiting.writes, []);
});
