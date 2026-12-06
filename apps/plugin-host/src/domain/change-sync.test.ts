import assert from "node:assert/strict";
import test from "node:test";
import type { ChangeRequestStatus } from "@autopilot/contracts";
import { sameChangeRequest } from "./change-sync";
import { parseStoredChange } from "./views";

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

test("an unchanged provider reading does not churn the cached state", () => {
  assert.equal(sameChangeRequest(change(), change()), true);
});

test("a changed review state or head is a real update", () => {
  assert.equal(sameChangeRequest(change(), change({ mergeableState: "blocked" })), false);
  assert.equal(sameChangeRequest(change(), change({ draft: true })), false);
  assert.equal(
    sameChangeRequest(change(), change({ headSha: "3333333333333333333333333333333333333333" })),
    false,
  );
});

test("a legacy or malformed cached value is treated as not read yet", () => {
  assert.equal(parseStoredChange(null), null);
  assert.equal(parseStoredChange("not json"), null);
  assert.equal(parseStoredChange({ provider: "github" }), null);
  assert.equal(parseStoredChange({ provider: "github", mergeableState: "clean" }), null);
  assert.equal(parseStoredChange({ ...change(), merged: "yes" }), null);
  // Cached readings written before draft tracking default to "not a draft".
  assert.deepEqual(parseStoredChange(JSON.stringify(change())), { ...change(), draft: false });
  assert.deepEqual(parseStoredChange(JSON.stringify(change({ draft: true }))), change({ draft: true }));
});
