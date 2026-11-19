/*
 * Retained access to an external environment.
 *
 * An environment is anything outside the repository an engineering run needs:
 * a cloud project, a database, a third-party API. This module names no
 * provider. What the environment is, and how its access is managed, is
 * discovered by the agent and carried in the proposal as text.
 *
 * Two decisions, never one:
 *  - the identity, approved once per environment. After setup the grant is
 *    retained and a later run reads through it without asking again;
 *  - each write, approved at the point of use. A write is never retained, and
 *    no auto-approve setting covers it (see `accessApprovalCoveredByAutoApprove`).
 *
 * The credential's own scope is the least-privilege control; nothing here
 * negotiates a narrower one.
 */

/** The approval actions this feature adds to `approvals.action`. */
export const ACCESS_APPROVAL_ACTIONS = ["access_identity", "access_write", "access_followup"] as const;
export type AccessApprovalAction = (typeof ACCESS_APPROVAL_ACTIONS)[number];

export function isAccessApprovalAction(action: unknown): action is AccessApprovalAction {
  return ACCESS_APPROVAL_ACTIONS.includes(action as AccessApprovalAction);
}

/**
 * Whether tool auto-approve (or an "always allow" rule) may decide this
 * approval. It never may: identity and write approvals always ask, and
 * follow-ups are the user's own action.
 */
export function accessApprovalCoveredByAutoApprove(_action: string): false {
  return false;
}

export type AccessGrantState =
  /** Proposed; the user has not decided the identity. */
  | "awaiting_identity"
  /** Identity approved; the setup the user owns is not finished. */
  | "setup_pending"
  /** Setup verified; read access is retained for later runs. */
  | "ready"
  /** The user declined the identity. */
  | "declined"
  /** Revoked; the credential is gone from the vault. */
  | "revoked";

export const ACCESS_GRANT_STATE_LABELS: Record<AccessGrantState, string> = {
  awaiting_identity: "Awaiting identity approval",
  setup_pending: "Identity approved · Setup pending",
  ready: "Read access retained",
  declined: "Identity declined",
  revoked: "Revoked",
};

/** How the environment's access is set up: a pull request, steps the user performs, or both. */
export type AccessSetupMode = "pull_request" | "manual" | "both";
export const ACCESS_SETUP_MODES: readonly AccessSetupMode[] = ["pull_request", "manual", "both"];

/** A step the user owns. `credential` is satisfied when the credential is in the vault. */
export interface AccessSetupStep {
  id: string;
  /** Who performs it, as a role ("Repository maintainer"), never a name. */
  owner: string;
  text: string;
  kind: "manual" | "credential";
  done: boolean;
}

export interface AccessGrantView {
  id: string;
  projectId: string;
  /** Human environment name, e.g. "Kadima Tech / canvas-ai / Production". */
  environment: string;
  /** What the environment is, in the agent's words ("cloud project"). Two environments of one kind are separate grants. */
  kind: string;
  /** The agent's own identity in that environment. Never the user's login. */
  identity: string;
  state: AccessGrantState;
  stateLabel: string;
  setupMode: AccessSetupMode;
  setup: AccessSetupStep[];
  approvedBy: string | null;
  approvedAt: string | null;
  lastUsedAt: string | null;
  revokedAt: string | null;
  createdAt: string;
}

/** The two moments of the design share these fields. */
export function accessGrantFields(grant: Pick<AccessGrantView, "id" | "environment" | "identity">, state: string): string {
  return `Environment: ${grant.environment}\nAgent identity: ${grant.identity}\nGrant: ${grant.id} · ${state}`;
}

/** Steps still owed by the user, in order. */
export function remainingSetupSteps(steps: readonly AccessSetupStep[]): AccessSetupStep[] {
  return steps.filter((step) => !step.done);
}

/** The exact next step, as one sentence the user can act on; null when nothing remains. */
export function nextSetupStepText(steps: readonly AccessSetupStep[]): string | null {
  const next = remainingSetupSteps(steps)[0];
  return next ? `${next.owner}: ${next.text}` : null;
}

/** A stable key for an environment name, so a re-proposal finds the same grant. */
export function accessEnvironmentKey(environment: string): string {
  return environment
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 120);
}

export const ACCESS_WRITE_NEVER_RETAINED =
  "Future writes each require explicit approval.";

/** One write approved through a grant: an event with its approver and time, never a standing permission. */
export interface AccessInventoryWrite {
  operation: string;
  target: string;
  approvedBy: string | null;
  approvedAt: string | null;
}

/**
 * One row of Settings › External access: a grant with the project it belongs
 * to, the request waiting on the user, and the writes approved through it.
 */
export interface AccessInventoryEntry extends AccessGrantView {
  projectName: string;
  /** The read scope as the agent described it in its identity proposal; falls back to the environment kind. */
  readScope: string;
  /** The conversation that asked, as its title. */
  source: string | null;
  /** The identity approval waiting on the user, when the grant is awaiting one. */
  pendingApprovalId: string | null;
  writes: AccessInventoryWrite[];
}
