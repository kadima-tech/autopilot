import assert from "node:assert/strict";
import test from "node:test";
import type { ChangeRequestStatus, WorkstreamView } from "@autopilot/contracts";
import {
  changeRequestNoun,
  mostRestrictiveChange,
  reviewStateDetail,
  reviewStateLabel,
  workspaceAction,
  workstreamMadeNoChanges,
  workstreamReviewLabel,
  type WorkspaceActionInput,
} from "../src/lib/change";

function change(overrides: Partial<ChangeRequestStatus> = {}): ChangeRequestStatus {
  return {
    provider: "github",
    number: 42,
    url: "https://github.com/acme/app/pull/42",
    state: "open",
    merged: false,
    mergeable: true,
    mergeableState: "clean",
    headBranch: "agent/add-notes",
    headSha: "1111111111111111111111111111111111111111",
    baseSha: "2222222222222222222222222222222222222222",
    mergeCommitSha: null,
    ...overrides,
  };
}

test("a blocked PR is labelled as blocked rather than ready", () => {
  assert.equal(reviewStateLabel(change({ mergeable: true, mergeableState: "blocked" }), "pull request"), "Blocked");
  assert.equal(reviewStateLabel(change({ mergeable: false, mergeableState: "dirty" }), "pull request"), "Conflicts");
  assert.equal(reviewStateLabel(change(), "pull request"), "Ready");
  assert.equal(reviewStateLabel(null, "pull request"), null);
});

test("an unread provider state says checking, never ready", () => {
  assert.equal(reviewStateLabel(change({ mergeable: null, mergeableState: "unknown" }), "pull request"), "Checking");
  assert.match(
    reviewStateDetail(change({ mergeable: null, mergeableState: "unknown" }), "pull request") ?? "",
    /waiting for github/i,
  );
});

test("provider vocabulary matches the change request kind", () => {
  assert.equal(changeRequestNoun("gitlab"), "merge request");
  assert.equal(changeRequestNoun("github"), "pull request");
  assert.equal(changeRequestNoun(null), "pull request");
});

test("a late older reading cannot turn a blocked or merged change green", () => {
  const blocked = change({ mergeable: true, mergeableState: "blocked" });
  const merged = change({ merged: true, mergeableState: "merged" });

  assert.equal(mostRestrictiveChange(change(), blocked)?.mergeableState, "blocked");
  assert.equal(mostRestrictiveChange(change(), merged)?.merged, true);
  assert.equal(mostRestrictiveChange(null, change())?.mergeableState, "clean");
  assert.equal(mostRestrictiveChange(null, null), null);
});

function workstream(overrides: Partial<WorkstreamView> = {}): WorkstreamView {
  return {
    id: "ws_1",
    projectId: "project_1",
    title: "Add notes",
    objective: "",
    status: "ready_to_merge",
    branch: "agent/add-notes",
    baseBranch: "main",
    repoId: "repo_1",
    source: null,
    createdAt: "2026-11-08T10:00:00.000Z",
    updatedAt: "2026-11-08T10:00:00.000Z",
    prUrl: "https://github.com/acme/app/pull/42",
    prNumber: 42,
    prProvider: "github",
    changeRequest: change(),
    archived: false,
    latestRun: null,
    runCount: 0,
    attentions: [],
    stats: {
      filesChanged: 1,
      additions: 2,
      deletions: 0,
      commits: 1,
      testsPassed: 1,
      testsFailed: 0,
      stepsDone: 1,
      stepsTotal: 1,
    },
    ...overrides,
  };
}

test("a row's review label never hides an active run or a finished workstream", () => {
  assert.equal(workstreamReviewLabel(workstream({ status: "running" })), null);
  assert.equal(workstreamReviewLabel(workstream({ status: "queued" })), null);
  assert.equal(workstreamReviewLabel(workstream({ status: "done" })), "Merged");
  assert.equal(workstreamReviewLabel(workstream()), "Ready");
  assert.equal(workstreamReviewLabel(workstream({ changeRequest: null })), "Checking");
  assert.equal(
    workstreamReviewLabel(workstream({ changeRequest: change({ mergeable: true, mergeableState: "blocked" }) })),
    "Blocked",
  );
});


function action(overrides: Partial<WorkspaceActionInput> = {}) {
  return workspaceAction({
    status: "ready_to_merge",
    archived: false,
    hasApproval: false,
    hasFailure: false,
    hasRun: true,
    hasChangeLink: true,
    change: change(),
    changeError: null,
    noun: "pull request",
    hasReviewProvider: true,
    canOpenChange: false,
    ...overrides,
  });
}

test("imported source statuses do not invent a run action", () => {
  assert.equal(action({ status: "backlog", hasRun: false }), null);
  // Imported work is "running" in the source tool, but has no run to cancel.
  assert.equal(action({ status: "running", hasRun: false }), null);
  // A real Autopilot run still exposes its cancel action.
  assert.equal(action({ status: "running", hasRun: true })?.kind, "cancel");
});

test("a draft is labelled as a draft and offers to be marked ready", () => {
  const draft = change({ draft: true });

  assert.equal(reviewStateLabel(draft, "pull request"), "Draft");
  assert.match(reviewStateDetail(draft, "pull request") ?? "", /draft/i);
  assert.equal(workstreamReviewLabel(workstream({ changeRequest: draft })), "Draft");

  const primary = action({ change: draft });
  assert.equal(primary?.kind, "mark-ready");
  assert.equal(primary?.label, "Set ready");
  assert.equal(primary?.disabled, false);

  // Readings cached before the boolean existed still carry GitHub's "draft"
  // mergeable state; that is enough to offer the same action.
  const legacy = action({ change: change({ mergeable: true, mergeableState: "draft" }) });
  assert.equal(legacy?.kind, "mark-ready");
});

test("the primary action follows the provider state instead of always merging", () => {
  const ready = action();
  assert.equal(ready?.kind, "merge");
  assert.equal(ready?.label, "Merge pull request");
  assert.equal(ready?.disabled, false);

  const conflicting = action({ change: change({ mergeable: false, mergeableState: "dirty" }) });
  assert.equal(conflicting?.kind, "fix-conflicts");
  assert.equal(conflicting?.label, "Fix conflicts");
  assert.equal(conflicting?.disabled, false);

  const merged = action({ change: change({ merged: true, mergeableState: "merged" }) });
  assert.equal(merged?.kind, "sync-merged");
  assert.match(merged?.label ?? "", /sync merged/i);

  const unknown = action({ change: change({ mergeable: null, mergeableState: "unknown" }) });
  assert.equal(unknown?.kind, "merge");
  assert.match(unknown?.label ?? "", /checking/i);
  assert.equal(unknown?.disabled, true);

  const blocked = action({ change: change({ mergeable: false, mergeableState: "blocked" }) });
  assert.equal(blocked?.disabled, true);
  assert.match(blocked?.title ?? "", /blocked|not mergeable/i);
});

test("an unlinked workstream offers the step its repository supports", () => {
  const local = action({ hasChangeLink: false, change: null, hasReviewProvider: false });
  assert.equal(local?.kind, "merge");
  assert.equal(local?.label, "Merge to main");

  const remote = action({
    hasChangeLink: false,
    change: null,
    hasReviewProvider: true,
    canOpenChange: true,
  });
  assert.equal(remote?.kind, "open-change");
  assert.equal(remote?.label, "Open pull request");
});

test("archived workstreams and active runs keep their own actions", () => {
  assert.equal(action({ archived: true }), null);

  const running = action({ status: "running" });
  assert.equal(running?.kind, "cancel");
  assert.equal(running?.label, "Cancel");

  const queued = action({ status: "queued" });
  assert.equal(queued?.kind, "cancel");

  const failed = action({ status: "failed" });
  assert.equal(failed?.kind, "retry");
  assert.equal(failed?.label, "Retry");

  const approval = action({ status: "needs_action", hasApproval: true });
  assert.equal(approval?.kind, "approve");
  assert.equal(approval?.label, "Approve");

  const failure = action({ status: "needs_action", hasFailure: true });
  assert.equal(failure?.kind, "retry");
  assert.equal(failure?.label, "Retry");
});

test("a finished run that changed nothing offers no pull request to open", () => {
  const unlinked = { hasChangeLink: false, change: null };
  assert.equal(action({ ...unlinked, canOpenChange: true })?.kind, "open-change");
  assert.equal(action({ ...unlinked, madeNoChanges: true }), null);
  assert.equal(action({ ...unlinked, hasReviewProvider: false, madeNoChanges: true }), null);
  assert.equal(action({ madeNoChanges: true })?.kind, "merge", "a linked PR keeps its own action");
  assert.equal(workstreamMadeNoChanges({ commits: 0, filesChanged: 0 }), true);
  assert.equal(workstreamMadeNoChanges({ commits: 1, filesChanged: 0 }), false);
  assert.equal(workstreamMadeNoChanges({ commits: 0, filesChanged: 2 }), false);
});
