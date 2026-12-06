import assert from "node:assert/strict";
import test from "node:test";
import {
  changeRequestBlocker,
  changeRequestNumber,
  changeRequestReadiness,
  isChangeRequestMergeable,
  type ChangeRequestStatus,
} from "@autopilot/contracts";
import { defaultChangeBody, resolveChangeRequest, type ChangeRequestSource } from "./change-request";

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

const source: ChangeRequestSource = {
  title: "Add notes",
  objective: "Let users create notes",
  summary: "Changed 3 files",
  branch: "agent/add-notes-ab12",
  stats: { filesChanged: 3, additions: 12, deletions: 2 },
};

test("the agent's title and description win over the platform defaults", () => {
  const resolved = resolveChangeRequest(source, {
    title: "  Add note creation  ",
    body: "Implements the create endpoint.",
    draft: true,
  });

  assert.deepEqual(resolved, {
    title: "Add note creation",
    body: "Implements the create endpoint.",
    draft: true,
  });
});

test("a completed run without a tool call still gets a usable default", () => {
  const resolved = resolveChangeRequest(source);

  assert.equal(resolved.title, "Add notes");
  assert.equal(resolved.draft, false);
  assert.match(resolved.body, /Let users create notes/);
  assert.match(resolved.body, /3 files, \+12 −2/);
  assert.match(resolved.body, /agent\/add-notes-ab12/);
});

test("an empty request falls back instead of producing a blank PR", () => {
  const resolved = resolveChangeRequest(source, { title: "   ", body: "  " });

  assert.equal(resolved.title, "Add notes");
  assert.equal(resolved.body, defaultChangeBody(source));
});

test("a provider conflict is never reported as mergeable", () => {
  const conflicting = change({ mergeable: false, mergeableState: "dirty" });

  assert.equal(changeRequestReadiness(conflicting), "conflict");
  assert.equal(isChangeRequestMergeable(conflicting), false);
  assert.match(changeRequestBlocker(conflicting, "pull request") ?? "", /conflicting/i);
});

test("a draft is not mergeable even when the branch itself is clean", () => {
  const draft = change({ draft: true, mergeable: true, mergeableState: "clean" });

  assert.equal(changeRequestReadiness(draft), "draft");
  assert.equal(isChangeRequestMergeable(draft), false);
  assert.match(changeRequestBlocker(draft, "pull request") ?? "", /draft/i);
});

test("review blockers are named instead of treated as ready", () => {
  const blocked = change({ mergeable: true, mergeableState: "blocked" });

  assert.equal(changeRequestReadiness(blocked), "blocked");
  assert.equal(isChangeRequestMergeable(blocked), false);
  assert.match(changeRequestBlocker(blocked, "pull request") ?? "", /state: blocked/i);
});

test("only an explicit mergeable answer unlocks the merge", () => {
  assert.equal(changeRequestReadiness(change()), "ready");
  assert.equal(changeRequestReadiness(change({ mergeable: null, mergeableState: "unknown" })), "unknown");
  assert.equal(changeRequestReadiness(change({ merged: true, mergeableState: "merged" })), "merged");
  assert.equal(changeRequestBlocker(change({ mergeable: null, mergeableState: "unknown" })), null);
});

test("a change request number is recovered from the link when the column is empty", () => {
  assert.equal(changeRequestNumber(null, "https://github.com/acme/app/pull/42"), 42);
  assert.equal(changeRequestNumber(null, "https://gitlab.com/acme/app/-/merge_requests/7"), 7);
  assert.equal(changeRequestNumber(7, "https://github.com/acme/app/pull/42"), 7);
  assert.equal(changeRequestNumber(null, null), null);
});
