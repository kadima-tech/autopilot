/*
 * How a workstream is presented, decided once and shipped with every
 * workstream view: the state its header and sidebar row show, the sidebar
 * group it belongs to, whether it is active or needs the user, and whether the
 * "This run stopped." banner shows. Clients render it; API readers (views,
 * planning, supervisor, voice) use `workstreamActive` / `workstreamNeedsAction`.
 * `crates/contracts/src/workstream_presentation.rs` is held to the same answers
 * by `fixtures/presentation.json`.
 */

import { type ChangeRequestReadiness,type ChangeRequestStatus,type PushRefusalKind } from "./index";

export const WORKSTREAM_STATES = [
  "archived",
  "no_branch",
  "queued",
  "working",
  "needs_you",
  "run_failed",
  "cancelled",
  "conflict",
  "ci_failing",
  "ci_running",
  "draft",
  "blocked",
  "ready_to_merge",
  "in_review",
  "merged",
  "reported",
] as const;
export type WorkstreamState = (typeof WORKSTREAM_STATES)[number];

export type PresentationTone = "faint" | "normal" | "accent" | "amber" | "red" | "green";

export const SIDEBAR_GROUPS = ["ready", "needs_action", "running", "backlog", "queued", "archived"] as const;
export type SidebarGroup = (typeof SIDEBAR_GROUPS)[number];

/** A CI reading of the branch, as the control plane last observed it. */
export interface CiObservation {
  /** `ok` when it was read; anything else says why it was not. */
  state: string;
  /** The newest commit's runs rolled up: passed, failed, running, pending, cancelled, skipped. */
  status: string | null;
  conclusion: string | null;
  verifiedAt: string | null;
}

/** What presentation reads from a workstream view. */
export interface PresentationInput {
  status: string;
  archived: boolean;
  branch: string;
  prNumber: number | null;
  prUrl: string | null;
  changeRequest?: ChangeRequestStatus | null;
  ci?: CiObservation | null;
  attentionCount: number;
  latestRunStatus: string | null;
  /** An investigation: it has no branch or change request, and finishes by reporting its findings. */
  investigation?: boolean;
}

export interface WorkstreamPresentation {
  state: WorkstreamState;
  label: string;
  tone: PresentationTone;
  group: SidebarGroup;
  active: boolean;
  needsAction: boolean;
  /** The "This run stopped." banner: the latest run failed or stalled. */
  stopped: boolean;
}

export interface AutoArchiveInput {
  status: string;
  archived: boolean;
  /** Someone archived or restored it since it last finished (a merge or an integration after the decision makes it finished again). */
  archiveDecided: boolean;
  liveRun: boolean;
  unpushed: boolean;
  openChange: boolean;
  changeClosed: boolean;
  /** The forge reports its change request merged: the work is finished even before the local mirror has caught up. */
  changeMerged: boolean;
  attentionCount: number;
}

/** Whether a forge reading says the change request was merged. */
export function changeMerged(change: { state?: string | null; merged?: boolean | null } | null): boolean {
  if (!change) return false;
  return change.merged === true || (change.state ?? "").toLowerCase() === "merged";
}

/**
 * A workstream's state as the platform recorded it, built by the Rust server
 * from its projection (`apps/server/src/domain/workstream_brief.rs`). It is what a
 * run is briefed with and what `autopilot status` returns, so an agent reads
 * the same state the header and the sidebar show.
 */
export interface WorkstreamStateBrief {
  workstreamId: string;
  title: string;
  branch: string;
  baseBranch: string;
  status: string;
  /** The last event folded into this state. */
  version: number;
  presentation: WorkstreamPresentation;
  /** The newest commit known to be on the forge. */
  headSha: string | null;
  /** Commits only one computer holds, and why the forge refused them when it did. */
  unpushed: { computer: string; sha: string; refused: PushRefusalKind | null; fix: string | null } | null;
  changeRequest: { url: string; number: number; state: string; readiness: ChangeRequestReadiness } | null;
  ci: CiObservation | null;
  /** How the run before this one ended; null on a first run. */
  previousRun: { id: string; status: "completed" | "failed" | "cancelled"; error: string | null } | null;
  attentions: Array<{ kind: string; severity: string; title: string }>;
}
