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

/** How the environment's access is set up: a pull request, steps the user performs, or both. */
export type AccessSetupMode = "pull_request" | "manual" | "both";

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
  /** Human environment name, e.g. "Acme / storefront / Production". */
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
