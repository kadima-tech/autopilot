/*
 * How a workstream is presented, decided once and shipped with every
 * workstream view: the state its header and sidebar row show, the sidebar
 * group it belongs to, whether it is active or needs the user, and whether the
 * "This run stopped." banner shows. Clients render it; API readers (views,
 * planning, supervisor, voice) use `workstreamActive` / `workstreamNeedsAction`.
 * `crates/contracts/src/workstream_presentation.rs` is held to the same answers
 * by `fixtures/presentation.json`.
 */

import { changeRequestReadiness, type ChangeRequestReadiness, type ChangeRequestStatus, type PushRefusalKind } from "./index";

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

export const WORKSTREAM_STATE_LABELS: Record<WorkstreamState, { label: string; tone: PresentationTone }> = {
  archived: { label: "Archived", tone: "faint" },
  no_branch: { label: "No branch", tone: "faint" },
  queued: { label: "Queued", tone: "faint" },
  working: { label: "Working", tone: "amber" },
  needs_you: { label: "Needs you", tone: "amber" },
  run_failed: { label: "Run failed", tone: "red" },
  cancelled: { label: "Cancelled", tone: "faint" },
  conflict: { label: "Merge conflicts", tone: "amber" },
  ci_failing: { label: "CI failing", tone: "red" },
  ci_running: { label: "CI running", tone: "amber" },
  draft: { label: "Draft", tone: "normal" },
  blocked: { label: "Blocked", tone: "amber" },
  ready_to_merge: { label: "Ready to merge", tone: "green" },
  in_review: { label: "In review", tone: "accent" },
  merged: { label: "Merged", tone: "green" },
  reported: { label: "Findings reported", tone: "green" },
};

/** The workstream statuses that are still in play: not finished, not backlog. `in_progress` is the retired name of `running`. */
export const ACTIVE_WORKSTREAM_STATUSES = ["queued", "running", "in_progress", "needs_action", "ready_for_review", "ready_to_merge"] as const;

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

export function workstreamActive(input: Pick<PresentationInput, "status" | "archived">): boolean {
  return !input.archived && (ACTIVE_WORKSTREAM_STATUSES as readonly string[]).includes(input.status);
}

export function workstreamNeedsAction(input: Pick<PresentationInput, "status" | "archived" | "attentionCount">): boolean {
  return !input.archived && (input.status === "needs_action" || input.attentionCount > 0);
}

function sidebarGroup(input: PresentationInput): SidebarGroup {
  if (input.archived) return "archived";
  switch (input.status) {
    case "ready_for_review":
    case "ready_to_merge":
      return "ready";
    case "running":
    case "in_progress":
      return "running";
    case "backlog":
      return "backlog";
    case "queued":
      return "queued";
    default:
      return "needs_action";
  }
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

export function autoArchiveReason(input: AutoArchiveInput): string | null {
  if (input.archived || input.archiveDecided || input.liveRun || input.unpushed) return null;
  if (input.status === "done") return "finished: done";
  if (input.changeMerged) return "finished: merged";
  if (input.openChange || input.attentionCount > 0) return null;
  if (input.status === "cancelled") return "finished: cancelled";
  if (input.changeClosed) return "finished: change closed";
  if (input.status === "failed") return "finished: failed";
  return null;
}

/** Whether a forge reading says the change request was merged. */
export function changeMerged(change: { state?: string | null; merged?: boolean | null } | null): boolean {
  if (!change) return false;
  return change.merged === true || (change.state ?? "").toLowerCase() === "merged";
}

export function linkedChangeFlags(
  linked: boolean,
  change: { state?: string | null; merged?: boolean | null } | null,
): { openChange: boolean; changeClosed: boolean } {
  if (!change) return { openChange: linked, changeClosed: false };
  const state = (change.state ?? "").toLowerCase();
  if (changeMerged(change)) return { openChange: false, changeClosed: false };
  if (state === "closed" || state === "locked") return { openChange: false, changeClosed: true };
  if (linked || state.length > 0) return { openChange: true, changeClosed: false };
  return { openChange: false, changeClosed: false };
}

function workstreamState(input: PresentationInput): WorkstreamState {
  if (input.archived) return "archived";
  if (input.investigation) {
    if (input.status === "done") return "reported";
    if (input.status === "queued") return "queued";
  }
  switch (input.status) {
    case "done":
      return "merged";
    case "cancelled":
      return "cancelled";
    case "failed":
      return "run_failed";
    case "needs_action":
      return "needs_you";
    case "running":
    case "in_progress":
      return "working";
  }
  if (input.branch.trim() === "" || input.status === "backlog") return "no_branch";
  if (input.status === "queued") return "queued";
  const ci = input.ci?.state === "ok" ? input.ci.status : null;
  const readiness = changeRequestReadiness(input.changeRequest);
  if (readiness === "merged") return "merged";
  if (readiness === "conflict") return "conflict";
  if (ci === "failed") return "ci_failing";
  if (readiness === "draft") return "draft";
  if (ci === "running" || ci === "pending") return "ci_running";
  if (readiness === "blocked") return "blocked";
  if (readiness === "ready") return "ready_to_merge";
  // A branch merged locally, with no change request, is ready once the run says so.
  const linked = input.prNumber != null || input.prUrl != null;
  if (!linked && input.status === "ready_to_merge") return "ready_to_merge";
  return "in_review";
}

export function workstreamPresentation(input: PresentationInput): WorkstreamPresentation {
  const state = workstreamState(input);
  return {
    state,
    ...WORKSTREAM_STATE_LABELS[state],
    group: sidebarGroup(input),
    active: workstreamActive(input),
    needsAction: workstreamNeedsAction(input),
    stopped: !input.archived && (input.latestRunStatus === "failed" || input.latestRunStatus === "stalled"),
  };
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
