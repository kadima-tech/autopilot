import assert from "node:assert/strict";
import test from "node:test";
import type { ChangeRequestStatus, WorkstreamView } from "@autopilot/contracts";
import { changeRequestNoun, mostRestrictiveChange, reviewStateDetail, reviewStateLabel, workstreamReviewLabel } from "../src/lib/change";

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
