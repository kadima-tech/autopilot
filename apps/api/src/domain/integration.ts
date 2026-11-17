import type { ProviderCapabilities } from "./providers/types";
import { isConflictingMergeState, isMergeableMergeState } from "@autopilot/contracts";

/**
 * Integration is a decision, not a git command.
 *
 * The local mirror is evidence of what Autopilot did, never evidence that a
 * forge merged anything. This module is pure so the rule "do not claim a merge
 * the provider did not perform" can be tested without a provider, a network or
 * a repository.
 */
export type IntegrationAction =
  | "local-fast-forward"
  | "merge-pr"
  | "sync-then-merge-pr"
  /** The forge already merged it: advance the mirror instead of merging again. */
  | "sync-merged-pr"
  | "refuse";

export interface IntegrationInput {
  /** What the selected provider can actually do. */
  capabilities: ProviderCapabilities;
  /** Whether the workstream is linked to a PR/MR. */
  hasChangeRequest: boolean;
  /** Provider-normalized mergeable state, or null when there is no CR. */
  mergeableState: string | null;
  /** The provider still has the change in draft state. */
  draft?: boolean;
  /** `refs/heads/<base>` in the bare mirror, or null when it does not exist. */
  localBaseSha: string | null;
  /** `refs/remotes/origin/<base>` after an explicit fetch, or null. */
  remoteBaseSha: string | null;
  /** False for a forge workspace: the control plane keeps no mirror, so there is no base to read or sync. */
  mirror?: boolean;
}

export interface IntegrationDecision {
  action: IntegrationAction;
  reason: string;
}

export function decideIntegration(input: IntegrationInput): IntegrationDecision {
  const { capabilities, hasChangeRequest, mergeableState, draft, localBaseSha, remoteBaseSha } = input;
  const mirror = input.mirror !== false;

  // A linked change request is a promise to merge that PR/MR. A provider that
  // cannot do that must not fall back to moving the mirror and calling it done.
  if (hasChangeRequest && !capabilities.changeRequests) {
    return {
      action: "refuse",
      reason: "This workstream is linked to a change request, but the selected provider cannot merge change requests. Merge it on the provider or re-open it with a supported provider.",
    };
  }

  // A provider with no push and no review step is the local mirror. It is the
  // only case where fast-forwarding the mirror is the whole integration.
  if (!capabilities.push && !capabilities.changeRequests) {
    return {
      action: "local-fast-forward",
      reason: "No remote review provider is configured; fast-forward the local mirror base branch.",
    };
  }

  if (!capabilities.changeRequests) {
    return {
      action: "refuse",
      reason: "This provider cannot merge change requests. Push and merge the branch on the provider, then sync the mirror.",
    };
  }

  if (!hasChangeRequest) {
    return {
      action: "refuse",
      reason: "This repository has a remote provider but no change request. Open a pull request first, then merge it.",
    };
  }

  if (mirror && remoteBaseSha === null) {
    return {
      action: "refuse",
      reason: "The remote base branch could not be read after fetching from origin. Refusing to guess whether it moved.",
    };
  }

  const state = (mergeableState ?? "unknown").toLowerCase();
  if (state === "merged") {
    return {
      action: "sync-merged-pr",
      reason: "The provider reports this change request already merged; advance the local mirror to the merged base instead of merging it again.",
    };
  }

  if (draft || state === "draft") {
    return {
      action: "refuse",
      reason: "The change request is still a draft; mark it ready for review before merging.",
    };
  }

  if (isConflictingMergeState(state)) {
    return {
      action: "refuse",
      reason: "The change request is conflicting on the provider; resolve the conflict before merging.",
    };
  }

  if (!isMergeableMergeState(state)) {
    return {
      action: "refuse",
      reason: `The change request is not mergeable (state: ${state}); resolve it on the provider before merging.`,
    };
  }

  if (!mirror) {
    return { action: "merge-pr", reason: "The change request is mergeable; its branch lives on the forge, so there is no mirror to sync." };
  }

  if (localBaseSha === null) {
    return {
      action: "sync-then-merge-pr",
      reason: "The local mirror has no base branch; sync it from origin before merging the change request.",
    };
  }

  if (localBaseSha !== remoteBaseSha) {
    return {
      action: "sync-then-merge-pr",
      reason: "The local mirror base is out of sync with origin; sync it from origin before merging the change request.",
    };
  }

  return {
    action: "merge-pr",
    reason: "The change request is mergeable and the local mirror matches origin.",
  };
}
