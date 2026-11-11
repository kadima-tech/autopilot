import {
  changeRequestBlocker,
  changeRequestReadiness,
  isChangeRequestDraft,
  type ChangeRequestReadiness,
  type ChangeRequestStatus,
  type WorkstreamStatus,
  type WorkstreamView,
} from "@autopilot/contracts";

const REVIEW_PRIORITY: Record<ChangeRequestReadiness, number> = {
  merged: 6,
  conflict: 5,
  blocked: 5,
  draft: 4,
  unknown: 3,
  ready: 1,
};

/**
 * Keep the safer of two provider readings.
 *
 * The detail pane and the server poll can be in flight at the same time; a
 * late-arriving older answer must not turn a merged/blocked PR green again.
 */
export function mostRestrictiveChange(
  left: ChangeRequestStatus | null | undefined,
  right: ChangeRequestStatus | null | undefined,
): ChangeRequestStatus | null {
  if (!left) return right ?? null;
  if (!right) return left;
  const leftRank = REVIEW_PRIORITY[changeRequestReadiness(left)];
  const rightRank = REVIEW_PRIORITY[changeRequestReadiness(right)];
  return leftRank >= rightRank ? left : right;
}

/** GitLab calls it a merge request; everything else here calls it a pull request. */
export function changeRequestNoun(provider: string | null | undefined): "merge request" | "pull request" {
  return provider === "gitlab" ? "merge request" : "pull request";
}

/**
 * A short, provider-aware label for the review state.
 *
 * "Ready" is never inferred from run completion: when the forge has not
 * answered yet the label is "Checking", and a conflict/blocker is named
 * instead of being shown as mergeable.
 */
export function reviewStateLabel(
  change: ChangeRequestStatus | null | undefined,
  _noun: string,
): string | null {
  if (!change) return null;
  switch (changeRequestReadiness(change)) {
    case "merged":
      return "Merged";
    case "draft":
      return "Draft";
    case "conflict":
      return "Conflicts";
    case "blocked":
      return "Blocked";
    case "ready":
      return "Ready";
    case "unknown":
      return "Checking";
    default:
      return "Checking";
  }
}

/**
 * The review label for a list/sidebar row. Null means the normal status label
 * should be used: either the workstream has no linked change request, or it is
 * still queued/running and that state is more important than review.
 */
export function workstreamReviewLabel(workstream: WorkstreamView): string | null {
  if (workstream.status === "done") return "Merged";
  if (workstream.status !== "ready_to_merge" && workstream.status !== "ready_for_review") return null;
  if (!workstream.prUrl && workstream.prNumber == null) return null;
  // A linked change request with no cached reading is unknown, never "ready":
  // the server has not confirmed mergeability yet.
  if (!workstream.changeRequest) return "Checking";
  return reviewStateLabel(workstream.changeRequest, changeRequestNoun(workstream.prProvider));
}

/** The provider-side detail shown under the status pill. */
export function reviewStateDetail(
  change: ChangeRequestStatus | null | undefined,
  noun: string,
): string | null {
  if (!change) return null;
  switch (changeRequestReadiness(change)) {
    case "merged":
      return `This ${noun} is already merged on ${change.provider}. Sync the local base to finish.`;
    case "draft":
      return `This ${noun} is still a draft on ${change.provider}. Mark it ready for review before merging.`;
    case "conflict":
      return `This ${noun} conflicts on ${change.provider}. Resolve the conflict before merging.`;
    case "blocked":
      return `This ${noun} is blocked on ${change.provider} (state: ${change.mergeableState}).`;
    case "ready":
      return null;
    case "unknown":
      return `Waiting for ${change.provider} to report whether this ${noun} can merge.`;
    default:
      return null;
  }
}

export type WorkspaceActionKind =
  | "approve"
  | "cancel"
  | "retry"
  | "merge"
  | "sync-merged"
  | "mark-ready"
  | "fix-conflicts"
  | "open-change";

export interface WorkspaceAction {
  kind: WorkspaceActionKind;
  label: string;
  disabled: boolean;
  /** Why the action is unavailable, shown on hover and in a banner. */
  title?: string;
}

export interface WorkspaceActionInput {
  status: WorkstreamStatus;
  archived: boolean;
  hasApproval: boolean;
  /** A failed or stalled run is waiting for a retry. */
  hasFailure: boolean;
  hasRun: boolean;
  hasChangeLink: boolean;
  /** Live provider reading, or the last cached one. Null means not read yet. */
  change: ChangeRequestStatus | null;
  changeError?: string | null;
  noun: string;
  /** A review provider is configured for this project's remote. */
  hasReviewProvider: boolean;
  /** Opening a change request is allowed (finished run, remote, provider). */
  canOpenChange: boolean;
  /** The finished run committed nothing, so there is no branch to review. */
  madeNoChanges?: boolean;
}

/** A run that committed nothing and touched no files leaves nothing to review or merge. */
export function workstreamMadeNoChanges(stats: { commits?: number; filesChanged: number }): boolean {
  return (stats.commits ?? 0) === 0 && stats.filesChanged === 0;
}

/**
 * The one primary action for a workspace, chosen from what the forge and the
 * run actually report.
 *
 * The label is the user's next step, not a fixed "Merge": a draft has to be
 * published first, a conflicting branch needs an agent turn, and a merged PR
 * only needs its base synced locally. Returning null means there is no
 * meaningful next step (for example an archived or cancelled workstream).
 */
export function workspaceAction(input: WorkspaceActionInput): WorkspaceAction | null {
  const {
    status,
    archived,
    hasApproval,
    hasFailure,
    hasRun,
    hasChangeLink,
    change,
    changeError,
    noun,
    hasReviewProvider,
    canOpenChange,
    madeNoChanges,
  } = input;

  if (archived) return null;
  if (hasApproval) return { kind: "approve", label: "Approve", disabled: false };
  if (status === "needs_action" && hasFailure) {
    return hasRun
      ? { kind: "retry", label: "Retry", disabled: false }
      : { kind: "retry", label: "Retry", disabled: true, title: "There is no failed run to retry." };
  }
  // An imported branch can be "running" because its source tool already has
  // work, without an Autopilot run. There is nothing here to cancel or merge
  // yet.
  if (status === "running" || status === "queued") {
    return hasRun ? { kind: "cancel", label: "Cancel", disabled: false } : null;
  }
  if (status === "backlog") return null;
  if (status === "failed") {
    return hasRun
      ? { kind: "retry", label: "Retry", disabled: false }
      : { kind: "retry", label: "Retry", disabled: true, title: "There is no failed run to retry." };
  }
  if (status !== "ready_to_merge" && status !== "ready_for_review") return null;
  if (!hasChangeLink && madeNoChanges) return null;

  if (!hasChangeLink) {
    if (canOpenChange) return { kind: "open-change", label: `Open ${noun}`, disabled: false };
    if (!hasReviewProvider && status === "ready_to_merge") {
      return { kind: "merge", label: "Merge to main", disabled: false };
    }
    if (hasReviewProvider) {
      return {
        kind: "open-change",
        label: `Open ${noun}`,
        disabled: true,
        title: status === "ready_to_merge" ? "No review provider is available." : `Available once a run completes.`,
      };
    }
    return null;
  }

  if (!change) {
    return {
      kind: "merge",
      label: `Checking ${noun}…`,
      disabled: true,
      title: changeError ?? `Waiting for the provider to report whether this ${noun} can merge.`,
    };
  }

  if (change.merged) {
    return {
      kind: "sync-merged",
      label: `Sync merged ${noun}`,
      disabled: false,
      title: `The ${noun} is already merged; advance the local base to finish.`,
    };
  }

  if (isChangeRequestDraft(change)) {
    return {
      kind: "mark-ready",
      label: "Set ready",
      disabled: false,
      title: `This ${noun} is a draft. Mark it ready for review before merging.`,
    };
  }

  switch (changeRequestReadiness(change)) {
    case "conflict":
      return {
        kind: "fix-conflicts",
        label: "Fix conflicts",
        disabled: false,
        title: `This ${noun} conflicts with its base. Start a run to resolve the conflict.`,
      };
    case "ready":
      return { kind: "merge", label: `Merge ${noun}`, disabled: false };
    case "blocked":
      return {
        kind: "merge",
        label: `Merge ${noun}`,
        disabled: true,
        title: changeRequestBlocker(change, noun) ?? `This ${noun} is not mergeable yet.`,
      };
    case "unknown":
    default:
      return {
        kind: "merge",
        label: `Checking ${noun}…`,
        disabled: true,
        title: changeError ?? `Waiting for ${change.provider} to report whether this ${noun} can merge.`,
      };
  }
}
