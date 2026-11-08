import test from "node:test";
import assert from "node:assert/strict";
import { decideIntegration } from "./integration";

const remoteCaps = { push: true, changeRequests: true };
const localCaps = { push: false, changeRequests: false };
const localSha = "1111111111111111111111111111111111111111";
const remoteSha = "2222222222222222222222222222222222222222";

test("a conflicting change request is refused and names the conflict", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: true,
    mergeableState: "conflicting",
    localBaseSha: localSha,
    remoteBaseSha: localSha,
  });

  assert.equal(decision.action, "refuse");
  assert.match(decision.reason, /conflicting/i);
});

test("a draft is refused even when the provider calls the branch mergeable", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: true,
    mergeableState: "clean",
    draft: true,
    localBaseSha: localSha,
    remoteBaseSha: localSha,
  });

  assert.equal(decision.action, "refuse");
  assert.match(decision.reason, /draft/i);
});

test("a dirty provider state is treated as a conflict", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: true,
    mergeableState: "dirty",
    localBaseSha: localSha,
    remoteBaseSha: localSha,
  });

  assert.equal(decision.action, "refuse");
  assert.match(decision.reason, /conflict/i);
});

test("a local mirror behind origin syncs before merging", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: true,
    mergeableState: "mergeable",
    localBaseSha: localSha,
    remoteBaseSha: remoteSha,
  });

  assert.equal(decision.action, "sync-then-merge-pr");
  assert.match(decision.reason, /origin/i);
});

test("a matching mirror merges through the provider", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: true,
    mergeableState: "clean",
    localBaseSha: localSha,
    remoteBaseSha: localSha,
  });

  assert.equal(decision.action, "merge-pr");
});

test("a remote repository without a change request is refused", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: false,
    mergeableState: null,
    localBaseSha: localSha,
    remoteBaseSha: localSha,
  });

  assert.equal(decision.action, "refuse");
  assert.match(decision.reason, /pull request/i);
});

test("a non-mergeable provider state is refused with the state named", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: true,
    mergeableState: "blocked",
    localBaseSha: localSha,
    remoteBaseSha: localSha,
  });

  assert.equal(decision.action, "refuse");
  assert.match(decision.reason, /blocked/);
});

test("the local mirror keeps fast-forward integration", () => {
  const decision = decideIntegration({
    capabilities: localCaps,
    hasChangeRequest: false,
    mergeableState: null,
    localBaseSha: localSha,
    remoteBaseSha: null,
  });

  assert.equal(decision.action, "local-fast-forward");
});

test("a linked change request is never fast-forwarded by a provider that cannot merge it", () => {
  const decision = decideIntegration({
    capabilities: localCaps,
    hasChangeRequest: true,
    mergeableState: "conflicting",
    localBaseSha: localSha,
    remoteBaseSha: null,
  });

  assert.equal(decision.action, "refuse");
  assert.match(decision.reason, /change request/i);
});

test("a change the provider already merged syncs the mirror instead of merging again", () => {
  const decision = decideIntegration({
    capabilities: remoteCaps,
    hasChangeRequest: true,
    mergeableState: "merged",
    localBaseSha: localSha,
    remoteBaseSha: remoteSha,
  });

  assert.equal(decision.action, "sync-merged-pr");
  assert.match(decision.reason, /already merged/i);
});
