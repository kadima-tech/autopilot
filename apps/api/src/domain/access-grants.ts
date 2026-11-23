/*
 * An agent's retained access to an external environment.
 *
 * Two approvals, never one:
 *  - `access_identity`: once per environment and identity. Afterwards read
 *    access is retained and a later run reads through it without asking;
 *  - `access_write`: per write, at the point of use. Single use, never
 *    retained, and decided only by an explicit user action.
 *
 * Both are rows in `approvals`, so the app shows them where it shows every
 * approval, in the activity. Neither is ever released by tool auto-approve or an
 * "always allow" rule: this module does not read the project's configuration.
 *
 * The credential is the native app's ciphertext under the install vault key,
 * delivered to a run only through `readAccess`, which applies the same runtime
 * gate as every other vault entry. There is no fallback: when no ready grant
 * exists the run is told the exact remaining step, and the user's own login is
 * never consulted.
 *
 * No provider is named here. Everything about an environment comes from the
 * agent's proposal as text.
 */

import {
  ACCESS_SETUP_MODES,
  ACCESS_WRITE_NEVER_RETAINED,
  accessEnvironmentKey,
  accessGrantFields,
  isCredentialCiphertext,
  nextSetupStepText,
  remainingSetupSteps,
  type AccessGrantView,
  type AccessSetupMode,
  type AccessSetupStep,
  type CredentialCiphertext,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { getVault, runtimeVaultAccess } from "./harness-credentials";
import { loadGrantRow, mapGrant, type Row } from "./access-grant-store";
import { newId } from "./ids";
import { recordAudit } from "./settings-audit";
import type { EventStore } from "./store";

export type AccessResult<T = unknown> =
  | ({ ok: true } & T)
  | { ok: false; error: string; needsYou?: string };

export interface AccessContext {
  db: Db;
  store: EventStore;
}

/** The run a tool call came from, already resolved from its token. */
export interface AccessRun {
  workstreamId: string;
  runId: string;
  taskId: string | null;
  projectId: string;
  runtimeId: string | null;
}

const text = (value: unknown, max: number): string => (typeof value === "string" ? value.trim().slice(0, max) : "");

export interface ProposeInput {
  environment: unknown;
  kind: unknown;
  identity: unknown;
  setupMode: unknown;
  steps: unknown;
  /** What the agent found about how access is managed today. */
  discovery?: unknown;
}

function proposalSteps(value: unknown): AccessSetupStep[] {
  const raw = Array.isArray(value) ? value : [];
  const steps: AccessSetupStep[] = raw.flatMap((item, index): AccessSetupStep[] => {
    if (!item || typeof item !== "object") return [];
    const step = item as Record<string, unknown>;
    const body = text(step.text, 600);
    if (!body) return [];
    return [{ id: `step_${index + 1}`, owner: text(step.owner, 80) || "You", text: body, kind: "manual", done: false }];
  });
  // The credential always reaches the vault, whatever else the setup involves.
  steps.push({
    id: "credential",
    owner: "Environment administrator",
    text: "Store the issued agent credential for this environment in the vault.",
    kind: "credential",
    done: false,
  });
  return steps;
}

function setupSummary(steps: readonly AccessSetupStep[]): string {
  return steps.map((step, index) => `${index + 1}. ${step.owner}: ${step.text}`).join("\n");
}

async function appendNote(ctx: AccessContext, run: AccessRun, message: string): Promise<void> {
  await ctx.store.append(run.workstreamId, [{ type: "run.progress", payload: { runId: run.runId, message } }], "worker");
}

async function requestApproval(
  ctx: AccessContext,
  run: AccessRun,
  action: "access_identity" | "access_write" | "access_followup",
  title: string,
  detail: string,
  scope: Record<string, unknown>,
): Promise<string> {
  const approvalId = newId("apv");
  await ctx.db.rows(
    `insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
     values ($1,$2,$3,$4,$5,$6::jsonb,'pending')`,
    [approvalId, run.workstreamId, run.taskId, run.runId, action, JSON.stringify(scope)],
  );
  await ctx.store.append(
    run.workstreamId,
    [
      {
        type: "approval.requested",
        payload: { approvalId, runId: run.runId, action, title, detail, severity: "normal", scope },
      },
    ],
    "worker",
  );
  return approvalId;
}

/** The labels the approval card shows. Present only on the actions this module owns. */
function identityScope(grant: AccessGrantView, explanation: string): Record<string, unknown> {
  return {
    grantId: grant.id,
    environment: grant.environment,
    identity: grant.identity,
    approveLabel: "Approve agent identity",
    declineLabel: "Decline identity",
    alwaysAsk: true,
    explanation,
  };
}

/**
 * Propose an identity for an environment. Idempotent: an environment that
 * already has a live grant reuses it, so a later run never asks again.
 */
export async function proposeAccess(
  ctx: AccessContext,
  run: AccessRun,
  input: ProposeInput,
): Promise<AccessResult<{ grant: AccessGrantView; approvalId: string | null }>> {
  const environment = text(input.environment, 200);
  const identity = text(input.identity, 200);
  const kind = text(input.kind, 80);
  if (!environment) return { ok: false, error: "An environment name is required" };
  if (!identity) return { ok: false, error: "The agent identity name is required" };
  if (!kind) return { ok: false, error: "The kind of environment is required" };
  const setupMode = ACCESS_SETUP_MODES.includes(input.setupMode as AccessSetupMode)
    ? (input.setupMode as AccessSetupMode)
    : "manual";
  const key = accessEnvironmentKey(environment);
  if (!key) return { ok: false, error: "The environment name needs letters or digits" };

  const existing = await ctx.db.one<Row>(
    `select * from access_grants
      where project_id = $1 and environment_key = $2 and identity = $3 and state <> 'revoked'
      order by created_at desc limit 1`,
    [run.projectId, key, identity],
  );
  if (existing && existing.state !== "declined") {
    return { ok: true, grant: mapGrant(existing), approvalId: null };
  }

  const steps = proposalSteps(input.steps);
  let grantId: string;
  if (existing) {
    // Declined earlier: a fresh proposal reopens the same grant.
    grantId = String(existing.id);
    await ctx.db.rows(
      `update access_grants set state = 'awaiting_identity', setup_mode = $2, setup = $3::jsonb,
              environment = $4, kind = $5, updated_at = now() where id = $1`,
      [grantId, setupMode, JSON.stringify(steps), environment, kind],
    );
  } else {
    grantId = newId("gnt");
    await ctx.db.rows(
      `insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup_mode, setup)
       values ($1,$2,$3,$4,$5,$6,'awaiting_identity',$7,$8::jsonb)`,
      [grantId, run.projectId, environment, key, kind, identity, setupMode, JSON.stringify(steps)],
    );
  }
  const grant = mapGrant((await loadGrantRow(ctx.db, grantId))!);
  const discovery = text(input.discovery, 2000);
  const explanation = `Set up this agent identity${
    setupMode === "pull_request" ? " through a configuration PR" : setupMode === "both" ? " through a configuration PR and manual steps" : " through manual steps"
  }. Read access becomes retained after setup verification.`;
  const detail = [
    accessGrantFields(grant, grant.stateLabel),
    explanation,
    discovery && `Discovered: ${discovery}`,
    `Proposed setup:\n${setupSummary(steps)}`,
  ]
    .filter(Boolean)
    .join("\n\n");
  const approvalId = await requestApproval(ctx, run, "access_identity", "Approve agent identity", detail, identityScope(grant, explanation));
  return { ok: true, grant, approvalId };
}

/** A grant is ready only when every step, including the credential, is done. */
async function settleSetup(ctx: AccessContext, grantId: string): Promise<AccessGrantView> {
  const row = (await loadGrantRow(ctx.db, grantId))!;
  const grant = mapGrant(row);
  if (grant.state === "setup_pending" && remainingSetupSteps(grant.setup).length === 0) {
    await ctx.db.rows(`update access_grants set state = 'ready', updated_at = now() where id = $1`, [grantId]);
    await recordAudit(ctx.db, {
      action: "access.ready",
      subjectKind: "credential",
      subjectId: grantId,
      subjectLabel: `${grant.identity} · ${grant.environment}`,
    });
    await closeSetupFollowups(ctx, grantId);
    return mapGrant((await loadGrantRow(ctx.db, grantId))!);
  }
  return grant;
}

/** Setup finished by itself (the last step landed): the "Verify setup" card has nothing left to ask. */
async function closeSetupFollowups(ctx: AccessContext, grantId: string): Promise<void> {
  for (const approval of await openFollowups(ctx, grantId, "verify_setup")) {
    await ctx.db.rows(
      `update approvals set status = 'approved', note = 'Setup verified', resolved_at = now(), resolved_by = 'system' where id = $1`,
      [approval.id],
    );
    await ctx.store.append(
      String(approval.workstream_id),
      [{ type: "approval.resolved", payload: { approvalId: String(approval.id), decision: "approved", note: "Setup verified" } }],
      "system",
    );
  }
}

async function updateSteps(db: Db, grantId: string, steps: AccessSetupStep[]): Promise<void> {
  await db.rows(`update access_grants set setup = $2::jsonb, updated_at = now() where id = $1`, [
    grantId,
    JSON.stringify(steps),
  ]);
}

/** The user marks a manual step they performed (a merged PR, a console step). */
export async function completeSetupStep(
  ctx: AccessContext,
  grantId: string,
  stepId: string,
): Promise<AccessResult<{ grant: AccessGrantView }>> {
  const row = await loadGrantRow(ctx.db, grantId);
  if (!row) return { ok: false, error: "Unknown access grant" };
  const grant = mapGrant(row);
  if (grant.state !== "setup_pending") return { ok: false, error: "This grant is not waiting for setup" };
  const step = grant.setup.find((candidate) => candidate.id === stepId);
  if (!step) return { ok: false, error: "Unknown setup step" };
  // The credential step is satisfied by the vault, never by a claim.
  if (step.kind === "credential") return { ok: false, error: "Store the credential in the vault to finish this step" };
  await updateSteps(ctx.db, grantId, grant.setup.map((s) => (s.id === stepId ? { ...s, done: true } : s)));
  return { ok: true, grant: await settleSetup(ctx, grantId) };
}

/**
 * Store the issued credential for one grant. The value is the native app's
 * ciphertext under the vault key; this never sees plaintext.
 */
export async function storeAccessCredential(
  ctx: AccessContext,
  grantId: string,
  ciphertext: unknown,
): Promise<AccessResult<{ grant: AccessGrantView }>> {
  const row = await loadGrantRow(ctx.db, grantId);
  if (!row) return { ok: false, error: "Unknown access grant" };
  const grant = mapGrant(row);
  if (grant.state !== "setup_pending" && grant.state !== "ready") {
    return { ok: false, error: "Approve the agent identity before storing its credential" };
  }
  if (!isCredentialCiphertext(ciphertext)) {
    return { ok: false, error: "The credential must be the native app's ciphertext envelope" };
  }
  const vault = await getVault(ctx.db);
  if (!vault) return { ok: false, error: "Create the vault in the native app before storing a credential" };
  await ctx.db.rows(
    `update access_grants set ciphertext = $2::jsonb, vault_id = $3, updated_at = now() where id = $1`,
    [grantId, JSON.stringify(ciphertext as CredentialCiphertext), vault.id],
  );
  await updateSteps(ctx.db, grantId, grant.setup.map((s) => (s.kind === "credential" ? { ...s, done: true } : s)));
  await recordAudit(ctx.db, {
    action: row.ciphertext ? "access.credential.rotate" : "access.credential.store",
    subjectKind: "credential",
    subjectId: grantId,
    subjectLabel: `${grant.identity} · ${grant.environment}`,
  });
  return { ok: true, grant: await settleSetup(ctx, grantId) };
}

/** Revoke through the vault: the ciphertext is deleted, so no later run can read. */
export async function revokeAccess(ctx: AccessContext, grantId: string): Promise<AccessResult<{ grant: AccessGrantView }>> {
  const row = await loadGrantRow(ctx.db, grantId);
  if (!row) return { ok: false, error: "Unknown access grant" };
  const grant = mapGrant(row);
  if (grant.state === "revoked") return { ok: true, grant };
  await ctx.db.rows(
    `update access_grants set state = 'revoked', ciphertext = null, revoked_at = now(), updated_at = now() where id = $1`,
    [grantId],
  );
  await recordAudit(ctx.db, {
    action: "access.revoke",
    subjectKind: "credential",
    subjectId: grantId,
    subjectLabel: `${grant.identity} · ${grant.environment}`,
  });
  return { ok: true, grant: mapGrant((await loadGrantRow(ctx.db, grantId))!) };
}

/** The user's decision on an identity proposal. Called from the approval resolver. */
async function decideIdentity(
  ctx: AccessContext,
  approval: Row,
  scope: Record<string, any>,
  decision: "approved" | "denied",
  actorId: string,
): Promise<void> {
  const run = await runOfApproval(ctx, approval);
  const grantId = String(scope.grantId ?? "");
  const row = await loadGrantRow(ctx.db, grantId);
  if (!row || row.state !== "awaiting_identity") return;
  if (decision === "denied") {
    await ctx.db.rows(`update access_grants set state = 'declined', updated_at = now() where id = $1`, [grantId]);
    if (run) {
      await requestFollowup(ctx, run, mapGrant((await loadGrantRow(ctx.db, grantId))!), "reconsider_identity");
    }
    return;
  }
  await ctx.db.rows(
    `update access_grants set state = 'setup_pending', approved_by = $2, approved_at = now(), updated_at = now() where id = $1`,
    [grantId, actorId],
  );
  await recordAudit(ctx.db, {
    action: "access.identity.approve",
    subjectKind: "credential",
    subjectId: grantId,
    subjectLabel: `${row.identity} · ${row.environment}`,
    actorId,
    detail: { environment: String(row.environment), identity: String(row.identity), approvalId: String(approval.id) },
  });
  const grant = await settleSetup(ctx, grantId);
  if (run && grant.state !== "ready") await requestFollowup(ctx, run, grant, "verify_setup");
}

async function runOfApproval(ctx: AccessContext, approval: Row): Promise<AccessRun | null> {
  const ws = await ctx.db.one<Row>(`select project_id from workstreams where id = $1`, [approval.workstream_id]);
  if (!ws) return null;
  return {
    workstreamId: String(approval.workstream_id),
    runId: String(approval.run_id ?? ""),
    taskId: typeof approval.task_id === "string" ? approval.task_id : null,
    projectId: String(ws.project_id),
    runtimeId: null,
  };
}

type Followup = "verify_setup" | "reconsider_identity" | "reconsider_write";

/**
 * A needs-you card with exactly one action. It is how a blocked setup or a
 * declined request stays visible with what remains, as an open approval.
 */
async function requestFollowup(
  ctx: AccessContext,
  run: AccessRun,
  grant: AccessGrantView,
  next: Followup,
  extra: Record<string, unknown> = {},
): Promise<string> {
  const copy = {
    verify_setup: {
      title: "Waiting for access setup",
      approve: "Verify setup",
      body: () => `${accessGrantFields(grant, grant.stateLabel)}\n\nRemaining: ${nextSetupStepText(grant.setup) ?? "verification"}`,
    },
    reconsider_identity: {
      title: "Identity declined · Needs you",
      approve: "Request a fresh identity review",
      body: () =>
        `${accessGrantFields(grant, grant.stateLabel)}\n\nSetup has not started. The run still needs an approved identity for ${grant.environment}.`,
    },
    reconsider_write: {
      title: "Write declined · Needs you",
      approve: "Request a fresh write review",
      body: () =>
        `${accessGrantFields(grant, grant.stateLabel)}\n\nThe write remains unperformed. Retained read is still active.`,
    },
  }[next];
  return requestApproval(ctx, run, "access_followup", copy.title, copy.body(), {
    grantId: grant.id,
    environment: grant.environment,
    identity: grant.identity,
    next,
    approveLabel: copy.approve,
    declineLabel: null,
    alwaysAsk: true,
    ...extra,
  });
}

async function openFollowups(ctx: AccessContext, grantId: string, next?: Followup): Promise<Row[]> {
  const rows = await ctx.db.rows<Row>(`select * from approvals where action = 'access_followup' and status = 'pending'`);
  return rows.filter((row) => {
    const scope = scopeOf(row);
    return scope.grantId === grantId && (!next || scope.next === next);
  });
}

/** What a write approval is bound to besides its grant: an investigation command's target and exact command. */
const WRITE_BINDING_KEYS = ["targetId", "op", "command", "computerId", "computer", "investigation"] as const;

function writeBinding(scope: Record<string, any>): Record<string, unknown> {
  return Object.fromEntries(WRITE_BINDING_KEYS.filter((key) => scope[key] !== undefined).map((key) => [key, scope[key]]));
}

function scopeOf(approval: Row): Record<string, any> {
  const value = typeof approval.scope === "string" ? JSON.parse(approval.scope) : approval.scope;
  return value && typeof value === "object" ? value : {};
}

/** Why a verify attempt cannot pass yet: the exact remaining step. */
export async function verifySetup(
  ctx: AccessContext,
  grantId: string,
): Promise<AccessResult<{ grant: AccessGrantView }>> {
  const row = await loadGrantRow(ctx.db, grantId);
  if (!row) return { ok: false, error: "Unknown access grant" };
  const grant = await settleSetup(ctx, grantId);
  if (grant.state === "ready") return { ok: true, grant };
  const remaining = nextSetupStepText(grant.setup);
  return {
    ok: false,
    error: remaining ? `Setup is not finished. Remaining: ${remaining}` : "This grant is not waiting for setup",
    needsYou: remaining ?? undefined,
  };
}

/**
 * Checks that must pass before an access approval may be resolved. A follow-up
 * is the user's own action, so it cannot be declined, and "Verify setup" only
 * resolves once the setup really is finished.
 */
export async function precheckAccessApproval(
  ctx: AccessContext,
  approval: Row,
  decision: "approved" | "denied",
): Promise<AccessResult> {
  if (String(approval.action) !== "access_followup") return { ok: true };
  if (decision !== "approved") return { ok: false, error: "This request has no decline; it waits for your action" };
  const scope = scopeOf(approval);
  if (scope.next !== "verify_setup") return { ok: true };
  const verified = await verifySetup(ctx, String(scope.grantId ?? ""));
  return verified.ok ? { ok: true } : { ok: false, error: verified.error };
}

/**
 * Resolve an approval this module owns. Returns null when the approval is not
 * an access approval, so the caller keeps its own handling.
 */
export async function resolveAccessApproval(
  ctx: AccessContext,
  approval: Row,
  decision: "approved" | "denied",
  actorId: string,
): Promise<AccessResult | null> {
  const action = String(approval.action);
  const scope = scopeOf(approval);
  if (action === "access_identity") {
    await decideIdentity(ctx, approval, scope, decision, actorId);
    return { ok: true };
  }
  if (action === "access_write") {
    const run = await runOfApproval(ctx, approval);
    if (decision === "denied" && run) {
      const grant = await loadGrantRow(ctx.db, String(scope.grantId ?? ""));
      if (grant) await requestFollowup(ctx, run, mapGrant(grant), "reconsider_write", { target: scope.target, operation: scope.operation, ...writeBinding(scope) });
    }
    return { ok: true };
  }
  if (action === "access_followup") {
    const grantId = String(scope.grantId ?? "");
    const run = await runOfApproval(ctx, approval);
    if (scope.next === "reconsider_identity" && run) {
      const row = await loadGrantRow(ctx.db, grantId);
      if (!row) return { ok: false, error: "Unknown access grant" };
      const grant = mapGrant(row);
      await ctx.db.rows(`update access_grants set state = 'awaiting_identity', updated_at = now() where id = $1`, [grantId]);
      const reopened = mapGrant((await loadGrantRow(ctx.db, grantId))!);
      const explanation = "A fresh identity review of the same proposal.";
      await requestApproval(
        ctx,
        run,
        "access_identity",
        "Approve agent identity",
        `${accessGrantFields(reopened, reopened.stateLabel)}\n\n${explanation}\n\nProposed setup:\n${setupSummary(grant.setup)}`,
        identityScope(reopened, explanation),
      );
      return { ok: true };
    }
    if (scope.next === "reconsider_write" && run) {
      const row = await loadGrantRow(ctx.db, grantId);
      if (!row) return { ok: false, error: "Unknown access grant" };
      await requestWriteApproval(ctx, run, mapGrant(row), String(scope.target ?? ""), String(scope.operation ?? ""), writeBinding(scope));
      return { ok: true };
    }
    return { ok: true };
  }
  return null;
}

/* ------------------------------------------------------------------ */
/* Use by a run                                                        */
/* ------------------------------------------------------------------ */

/** The project's grant a call names, by id or environment; null when it has none. */
export async function pickGrant(ctx: AccessContext, run: Pick<AccessRun, "projectId">, selector: { grantId?: unknown; environment?: unknown }) {
  const grantId = text(selector.grantId, 100);
  if (grantId) {
    const row = await loadGrantRow(ctx.db, grantId);
    return row && String(row.project_id) === run.projectId ? row : null;
  }
  const key = accessEnvironmentKey(text(selector.environment, 200));
  if (!key) return null;
  return (
    (await ctx.db.one<Row>(
      `select * from access_grants where project_id = $1 and environment_key = $2 and state <> 'revoked'
        order by created_at desc limit 1`,
      [run.projectId, key],
    )) ?? null
  );
}

/** What still stands between a grant and retained read, as one step. */
export function grantRemainingStep(grant: AccessGrantView): string {
  return grant.state === "setup_pending"
    ? nextSetupStepText(grant.setup) ?? "Verify the setup"
    : grant.state === "awaiting_identity"
      ? "Approve the agent identity"
      : grant.state === "declined"
        ? "Request a fresh identity review"
        : "Propose a new agent identity";
}

/**
 * Read through a retained grant. A ready grant is delivered to the run with no
 * new approval. Anything else stops with the exact remaining step; the user's
 * own credentials are never a fallback.
 */
export async function readAccess(
  ctx: AccessContext,
  run: AccessRun,
  selector: { grantId?: unknown; environment?: unknown },
): Promise<AccessResult<{ grant: AccessGrantView; credential: { ciphertext: CredentialCiphertext } }>> {
  const row = await pickGrant(ctx, run, selector);
  if (!row) {
    return {
      ok: false,
      error: "No agent identity is approved for this environment. Propose one; the user's own login is never used.",
      needsYou: "Propose an agent identity for this environment",
    };
  }
  const grant = mapGrant(row);
  if (grant.state !== "ready") {
    const remaining = grantRemainingStep(grant);
    if (grant.state === "setup_pending" && (await openFollowups(ctx, grant.id, "verify_setup")).length === 0) {
      await requestFollowup(ctx, run, grant, "verify_setup");
    }
    return { ok: false, error: `${grant.stateLabel}. Remaining: ${remaining}`, needsYou: remaining };
  }
  if (!isCredentialCiphertext(row.ciphertext)) {
    return { ok: false, error: "The grant's credential is not in the vault", needsYou: "Store the issued credential in the vault" };
  }
  if (!run.runtimeId) return { ok: false, error: "This run has no runtime to deliver the credential to" };
  const delivery = await runtimeVaultAccess(ctx.db, run.runtimeId, String(row.vault_id ?? ""));
  if (!delivery.ok) return { ok: false, error: delivery.error, needsYou: "Approve this computer for the vault" };
  await ctx.db.rows(`update access_grants set last_used_at = now() where id = $1`, [grant.id]);
  await appendNote(ctx, run, `Read completed · Retained access · ${accessGrantFields(grant, grant.stateLabel).replace(/\n/g, " · ")}`);
  return { ok: true, grant, credential: { ciphertext: row.ciphertext } };
}

/**
 * Ask for one write through a grant. `extra` binds it to what performs it
 * (an investigation command keeps its target and exact command here).
 */
export async function requestWriteApproval(
  ctx: AccessContext,
  run: AccessRun,
  grant: AccessGrantView,
  target: string,
  operation: string,
  extra: Record<string, unknown> = {},
): Promise<string> {
  const detail = [
    accessGrantFields(grant, grant.stateLabel),
    `Target: ${target}\nOperation: ${operation}`,
    "One write. It is performed only if you approve it, and it is not retained.",
  ].join("\n\n");
  return requestApproval(ctx, run, "access_write", "Approve one write", detail, {
    grantId: grant.id,
    environment: grant.environment,
    identity: grant.identity,
    target,
    operation,
    approveLabel: "Approve one write",
    declineLabel: "Decline write",
    alwaysAsk: true,
    ...extra,
  });
}

/** Ask for one write. Always a new approval; nothing earlier covers it. */
export async function requestWrite(
  ctx: AccessContext,
  run: AccessRun,
  input: { grantId?: unknown; environment?: unknown; target?: unknown; operation?: unknown },
): Promise<AccessResult<{ approvalId: string }>> {
  const target = text(input.target, 300);
  const operation = text(input.operation, 1000);
  if (!target || !operation) return { ok: false, error: "A write needs a target and the operation to perform" };
  const row = await pickGrant(ctx, run, input);
  if (!row) return { ok: false, error: "No agent identity is approved for this environment", needsYou: "Propose an agent identity" };
  const grant = mapGrant(row);
  if (grant.state !== "ready") {
    return { ok: false, error: `${grant.stateLabel}. A write needs a ready grant.`, needsYou: nextSetupStepText(grant.setup) ?? "Finish the access setup" };
  }
  return { ok: true, approvalId: await requestWriteApproval(ctx, run, grant, target, operation) };
}

export type WriteDecision = "pending" | "approved" | "declined" | "performed";

async function writeApproval(ctx: AccessContext, run: AccessRun, approvalId: string): Promise<Row | null> {
  return (
    (await ctx.db.one<Row>(`select * from approvals where id = $1 and run_id = $2 and action = 'access_write'`, [
      approvalId,
      run.runId,
    ])) ?? null
  );
}

export async function writeStatus(
  ctx: AccessContext,
  run: AccessRun,
  approvalId: string,
): Promise<AccessResult<{ decision: WriteDecision; note?: string }>> {
  const approval = await writeApproval(ctx, run, approvalId);
  if (!approval) return { ok: false, error: "Unknown write approval" };
  const decision: WriteDecision = scopeOf(approval).performedAt
    ? "performed"
    : approval.status === "approved"
      ? "approved"
      : approval.status === "denied"
        ? "declined"
        : "pending";
  return { ok: true, decision, note: approval.note ?? undefined };
}

/**
 * The point of use. A write is authorized once, only for an approval the user
 * approved by an explicit action; a second attempt needs a new approval.
 */
export async function authorizeWrite(
  ctx: AccessContext,
  run: AccessRun,
  approvalId: string,
): Promise<AccessResult> {
  const approval = await writeApproval(ctx, run, approvalId);
  if (!approval) return { ok: false, error: "Unknown write approval" };
  if (approval.status !== "approved") {
    return { ok: false, error: "This write has not been approved; it is not performed", needsYou: "Approve or decline the write" };
  }
  const scope = scopeOf(approval);
  if (scope.performedAt) return { ok: false, error: "This write approval was already used; ask again for another write" };
  const grant = await loadGrantRow(ctx.db, String(scope.grantId ?? ""));
  if (!grant || grant.state !== "ready") return { ok: false, error: "The grant is no longer active" };
  await ctx.db.rows(`update approvals set scope = $2::jsonb where id = $1`, [
    approvalId,
    JSON.stringify({ ...scope, performedAt: new Date().toISOString() }),
  ]);
  return { ok: true };
}

/** Record the outcome of an authorized write in the activity. */
export async function completeWrite(
  ctx: AccessContext,
  run: AccessRun,
  approvalId: string,
  result: unknown,
): Promise<AccessResult> {
  const approval = await writeApproval(ctx, run, approvalId);
  if (!approval) return { ok: false, error: "Unknown write approval" };
  const scope = scopeOf(approval);
  if (!scope.performedAt) return { ok: false, error: "This write was not authorized" };
  const grant = await loadGrantRow(ctx.db, String(scope.grantId ?? ""));
  const view = grant ? mapGrant(grant) : null;
  await appendNote(
    ctx,
    run,
    `Write completed · ${text(result, 300) || String(scope.operation)} · ${
      view ? accessGrantFields(view, view.stateLabel).replace(/\n/g, " · ") : String(scope.environment)
    } · ${ACCESS_WRITE_NEVER_RETAINED}`,
  );
  return { ok: true };
}
