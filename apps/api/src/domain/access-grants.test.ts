import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { createVaultKey, encryptHarnessCredential, type AccessSetupStep } from "@autopilot/contracts";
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

const PROD = "Kadima Tech / canvas-ai / Production";
const STAGING = "Kadima Tech / canvas-ai / Staging";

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

  /** A run with its own token; a later run is a new row and token. */
  let n = 0;
  const startRun = async () => {
    n += 1;
    await db.rows(
      `insert into runs (id, task_id, workstream_id, status, adapter) values ($1,'task_1','ws_1','running','claude')`,
      [`run_${n}`],
    );
    await db.rows(
      `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token)
       values ($1,$2,'rt_1',1, now() + interval '1 hour',$3)`,
      [`lease_${n}`, `run_${n}`, `token-${n}`],
    );
    const token = `token-${n}`;
    const tool = (op: string, body: Record<string, unknown> = {}) => commands.accessTool({ token, op, body });
    return { token, tool, runId: `run_${n}` };
  };
  const decide = (approvalId: string, decision: "approved" | "denied", extra: Record<string, unknown> = {}) =>
    commands.execute({ type: "approval.resolve", payload: { approvalId, decision, ...extra } });
  const ctx = { db, store };
  const projection = async () => project(await store.forWorkstream("ws_1"));
  const pendingApprovals = async (action: string) =>
    db.rows<{ id: string; scope: any }>(`select id, scope from approvals where action = $1 and status = 'pending'`, [action]);
  const propose = (tool: (op: string, body?: Record<string, unknown>) => ReturnType<CommandService["accessTool"]>, environment = PROD, identity = "autopilot-canvas-ai-production-readiness") =>
    tool("propose", {
      environment,
      kind: "cloud project",
      identity,
      setupMode: "both",
      steps: [{ owner: "Repository maintainer", text: "Review and merge the access configuration PR." }],
    });
  const issueCredential = async (grantId: string) =>
    finishSteps(ctx, grantId, (step) => step.kind === "credential", await encryptHarnessCredential(vaultKey, "issued-agent-credential"));
  return { db, commands, ctx, startRun, decide, projection, pendingApprovals, propose, issueCredential, vaultKey };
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
  const proposed = await f.propose(run.tool, environment, identity);
  assert.equal(proposed.ok, true, proposed.error);
  const { grant, approvalId } = proposed.result as any;
  assert.equal((await f.decide(approvalId, "approved")).ok, true);
  await finishSteps(f.ctx, grant.id, (step) => step.id === "step_1");
  const stored = await f.issueCredential(grant.id);
  assert.equal(stored.ok, true);
  assert.equal(stored.ok && stored.grant.state, "ready");
  return grant.id as string;
}

test("a proposal names the environment and identity, and waits for the user even with auto-approve on", async (t) => {
  const f = await fixture(t, { autoApprove: true });
  const run = await f.startRun();
  const proposed = await f.propose(run.tool);
  assert.equal(proposed.ok, true, proposed.error);
  const { grant, approvalId } = proposed.result as any;
  assert.equal(grant.state, "awaiting_identity");
  assert.equal(grant.environment, PROD);
  assert.equal(grant.identity, "autopilot-canvas-ai-production-readiness");
  assert.equal(grant.setupMode, "both");
  assert.ok(grant.setup.some((s: any) => s.kind === "credential"));

  const [approval] = await f.pendingApprovals("access_identity");
  assert.equal(approval!.id, approvalId);
  assert.equal(approval!.scope.environment, PROD);
  assert.equal(approval!.scope.approveLabel, "Approve agent identity");
  assert.equal((await f.projection()).attentions.length, 1);

  // Auto-approve cannot cover it, nor can "always allow" or switching auto-approve on from it.
  assert.equal((await f.decide(approvalId, "approved", { remember: true })).ok, false);
  assert.equal((await f.decide(approvalId, "approved", { autoApprove: true })).ok, false);
  assert.equal((await f.pendingApprovals("access_identity")).length, 1);
  assert.equal((await f.db.rows(`select id from access_grants where state = 'awaiting_identity'`)).length, 1);
});

test("approving the identity records who approved it and leaves the exact remaining setup step", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant, approvalId } = (await f.propose(run.tool)).result as any;
  assert.equal((await f.decide(approvalId, "approved")).ok, true);

  const [row] = await f.db.rows<any>(`select * from access_grants where id = $1`, [grant.id]);
  assert.equal(row.state, "setup_pending");
  assert.equal(row.approved_by, "local-user");
  const audit = await f.db.rows<any>(`select detail from settings_audit where action = 'access.identity.approve'`);
  assert.equal(audit.length, 1);
  const detail = typeof audit[0].detail === "string" ? JSON.parse(audit[0].detail) : audit[0].detail;
  assert.equal(detail.environment, PROD);
  assert.equal(detail.identity, "autopilot-canvas-ai-production-readiness");

  // Not done yet: the run is blocked on a needs-you card naming the exact step.
  const read = await run.tool("read", { environment: PROD });
  assert.equal(read.ok, false);
  assert.match(read.needsYou ?? "", /Repository maintainer: Review and merge the access configuration PR/);
  const [followup] = await f.pendingApprovals("access_followup");
  assert.equal(followup!.scope.next, "verify_setup");
  assert.equal(followup!.scope.declineLabel, null);
  // "Verify setup" cannot be satisfied by clicking it.
  const early = await f.decide(followup!.id, "approved");
  assert.equal(early.ok, false);
  assert.match(early.error ?? "", /Remaining: Repository maintainer/);
  assert.equal((await f.decide(followup!.id, "denied")).ok, false);
});

test("a pending manual step blocks reads with no fallback to the user's credentials", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant, approvalId } = (await f.propose(run.tool)).result as any;
  await f.decide(approvalId, "approved");
  await finishSteps(f.ctx, grant.id, (step) => step.id === "step_1");
  // The merge is done, the credential is not in the vault.
  const read = await run.tool("read", { grantId: grant.id });
  assert.equal(read.ok, false);
  assert.match(read.needsYou ?? "", /Store the issued agent credential/);
  assert.equal(read.result, undefined);
  assert.equal(JSON.stringify(read).includes("ciphertext"), false);
  // An environment with no identity at all is also a stop, never a borrowed login.
  const none = await run.tool("read", { environment: STAGING });
  assert.equal(none.ok, false);
  assert.match(none.error ?? "", /user's own login is never used/);
});

test("retained read: a later run reads through the vault without a new approval, and the transcript holds no credential", async (t) => {
  const f = await fixture(t);
  const grantId = await readyGrant(f);
  const approvalsBefore = (await f.db.rows(`select id from approvals`)).length;

  const later = await f.startRun();
  const read = await later.tool("read", { environment: PROD });
  assert.equal(read.ok, true, read.error);
  const result = read.result as any;
  assert.equal(result.grant.id, grantId);
  assert.equal(result.grant.stateLabel, "Read access retained");
  assert.equal(result.credential.ciphertext.alg.length > 0, true);
  assert.equal((await f.db.rows(`select id from approvals`)).length, approvalsBefore);

  const events = JSON.stringify(await f.db.rows(`select type, payload from events`));
  assert.equal(events.includes(result.credential.ciphertext.ciphertext), false);
  assert.equal(events.includes("issued-agent-credential"), false);
  assert.match(events, /Read completed · Retained access/);
  const [row] = await f.db.rows<any>(`select last_used_at from access_grants where id = $1`, [grantId]);
  assert.ok(row.last_used_at);
});

test("a runtime the vault is not wrapped for gets no credential", async (t) => {
  const f = await fixture(t);
  await readyGrant(f);
  await f.db.rows(`delete from credential_vault_recipients`);
  const run = await f.startRun();
  const read = await run.tool("read", { environment: PROD });
  assert.equal(read.ok, false);
  assert.match(read.error ?? "", /not wrapped/);
});

test("declining the identity leaves the run needing you, and a fresh review reopens the same grant", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant, approvalId } = (await f.propose(run.tool)).result as any;
  assert.equal((await f.decide(approvalId, "denied")).ok, true);
  const [row] = await f.db.rows<any>(`select state from access_grants where id = $1`, [grant.id]);
  assert.equal(row.state, "declined");
  const [followup] = await f.pendingApprovals("access_followup");
  assert.equal(followup!.scope.next, "reconsider_identity");
  assert.equal((await f.projection()).attentions.length, 1);
  assert.equal((await run.tool("read", { grantId: grant.id })).ok, false);

  assert.equal((await f.decide(followup!.id, "approved")).ok, true);
  const [reopened] = await f.pendingApprovals("access_identity");
  assert.equal(reopened!.scope.grantId, grant.id);
  const [again] = await f.db.rows<any>(`select state from access_grants where id = $1`, [grant.id]);
  assert.equal(again.state, "awaiting_identity");
});

test("each write is approved at the point of use; auto-approve never performs it and an approval is single use", async (t) => {
  const f = await fixture(t, { autoApprove: true });
  const grantId = await readyGrant(f);
  const run = await f.startRun();

  const asked = await run.tool("write", { grantId, target: "readiness/access-proof", operation: "Set the proof marker to verified" });
  assert.equal(asked.ok, true, asked.error);
  const approvalId = (asked.result as any).approvalId as string;
  assert.deepEqual((await run.tool("write-status", { approvalId })).result, { decision: "pending", note: undefined });

  // Not performed while pending, even with tool auto-approve on.
  const early = await run.tool("write-authorize", { approvalId });
  assert.equal(early.ok, false);
  assert.match(early.error ?? "", /not been approved/);
  assert.equal((await f.decide(approvalId, "approved", { autoApprove: true })).ok, false);
  assert.equal((await f.decide(approvalId, "approved", { remember: true })).ok, false);

  assert.equal((await f.decide(approvalId, "approved")).ok, true);
  assert.equal((await run.tool("write-status", { approvalId })).result?.decision, "approved");
  assert.equal((await run.tool("write-authorize", { approvalId })).ok, true);
  assert.equal((await run.tool("write-authorize", { approvalId })).ok, false);
  assert.equal((await run.tool("write-complete", { approvalId, result: "marker set to verified" })).ok, true);
  assert.equal((await run.tool("write-status", { approvalId })).result?.decision, "performed");

  // The next write needs a new approval; retained read stays.
  const next = await run.tool("write", { grantId, target: "readiness/access-proof", operation: "Remove the marker" });
  assert.notEqual((next.result as any).approvalId, approvalId);
  assert.equal((await run.tool("read", { grantId })).ok, true);
  const events = JSON.stringify(await f.db.rows(`select payload from events`));
  assert.match(events, /Write completed · marker set to verified/);
  assert.match(events, /Future writes each require explicit approval/);
});

test("a declined write stays unperformed with the run needing you, and a fresh review asks again", async (t) => {
  const f = await fixture(t);
  const grantId = await readyGrant(f);
  const run = await f.startRun();
  const asked = await run.tool("write", { grantId, target: "readiness/access-proof", operation: "Set marker" });
  const approvalId = (asked.result as any).approvalId as string;
  assert.equal((await f.decide(approvalId, "denied", { note: "not now" })).ok, true);

  assert.equal((await run.tool("write-status", { approvalId })).result?.decision, "declined");
  assert.equal((await run.tool("write-authorize", { approvalId })).ok, false);
  assert.equal((await run.tool("write-complete", { approvalId })).ok, false);
  const [followup] = await f.pendingApprovals("access_followup");
  assert.equal(followup!.scope.next, "reconsider_write");
  assert.equal((await f.projection()).attentions.length, 1);
  // Declining a write never touches the retained read.
  assert.equal((await run.tool("read", { grantId })).ok, true);

  assert.equal((await f.decide(followup!.id, "approved")).ok, true);
  const [fresh] = await f.pendingApprovals("access_write");
  assert.notEqual(fresh!.id, approvalId);
  assert.equal(fresh!.scope.target, "readiness/access-proof");
});

test("a write needs a ready grant", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant } = (await f.propose(run.tool)).result as any;
  const asked = await run.tool("write", { grantId: grant.id, target: "x", operation: "y" });
  assert.equal(asked.ok, false);
  assert.equal((await f.pendingApprovals("access_write")).length, 0);
});

test("two environments of one kind are separate identities and grants", async (t) => {
  const f = await fixture(t);
  const prod = await readyGrant(f, PROD, "autopilot-canvas-ai-production-readiness");
  const run = await f.startRun();
  const staging = (await f.propose(run.tool, STAGING, "autopilot-canvas-ai-staging-readiness")).result as any;
  assert.notEqual(staging.grant.id, prod);
  assert.equal(staging.grant.state, "awaiting_identity");
  assert.notEqual(staging.approvalId, null);

  // Production stays readable; staging is not, and a re-proposal of production asks nothing.
  assert.equal((await run.tool("read", { environment: PROD })).ok, true);
  assert.equal((await run.tool("read", { environment: STAGING })).ok, false);
  const again = (await f.propose(run.tool)).result as any;
  assert.equal(again.grant.id, prod);
  assert.equal(again.approvalId, null);
  const grants = await f.db.rows<{ environment: string; identity: string }>(
    `select environment, identity from access_grants where project_id = 'proj_1' order by created_at, id`,
  );
  assert.deepEqual(grants.map((g) => g.environment), [PROD, STAGING]);
  assert.notEqual(grants[0]!.identity, grants[1]!.identity);
});

test("a revoked grant gives no later run a read", async (t) => {
  const f = await fixture(t);
  const grantId = await readyGrant(f);
  await f.db.rows(
    `update access_grants set state = 'revoked', ciphertext = null, revoked_at = now(), updated_at = now() where id = $1`,
    [grantId],
  );
  const run = await f.startRun();
  assert.equal((await run.tool("read", { environment: PROD })).ok, false);
});

test("setup is not verified before the identity is approved", async (t) => {
  const f = await fixture(t);
  const run = await f.startRun();
  const { grant } = (await f.propose(run.tool)).result as any;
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
  const proposed = await f.propose(pendingRun.tool, STAGING, "autopilot-staging");
  const pending = (proposed.result as any).approvalId as string;
  const grantId = await readyGrant(f);
  const run = await f.startRun();
  const write = await run.tool("write", { grantId, target: "preview-worker", operation: "Restart preview worker" });
  assert.equal(write.ok, true, write.error);
  assert.equal((await f.decide((write.result as any).approvalId, "approved")).ok, true);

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
