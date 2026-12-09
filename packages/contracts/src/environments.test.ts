import assert from "node:assert/strict";
import test from "node:test";
import {
  ENVIRONMENT_STALE_AFTER_MS,
  candidateLabel,
  environmentBlockerLine,
  environmentIsStale,
  environmentStateLine,
  environmentSummary,
  releaseConfirmationIssue,
  shortCommit,
  sortReleases,
  type EnvironmentBlocker,
  type EnvironmentStateView,
  type EnvironmentView,
  type ReleaseCandidateView,
} from "./environments";

function state(overrides: Partial<EnvironmentStateView> = {}): EnvironmentStateView {
  return {
    health: "healthy",
    version: "1.4.0",
    commit: "a1b2c3d4e5f6a7b8",
    deployedAt: "2026-11-13T10:00:00.000Z",
    checkedAt: "2026-11-13T10:00:00.000Z",
    source: "provider",
    stale: false,
    detail: null,
    checks: [],
    flags: [],
    ...overrides,
  };
}

function environment(overrides: Partial<EnvironmentView> = {}): EnvironmentView {
  return {
    id: "env_p1_production",
    projectId: "p1",
    name: "Production",
    kind: "production",
    url: "https://example.test",
    provider: "none",
    protected: true,
    derived: true,
    repositoryId: null,
    repositoryName: null,
    releaseFlow: null,
    detection: null,
    sortOrder: 0,
    requiredChecks: [],
    requiredFlags: [],
    state: state(),
    blockers: [],
    createdAt: "2026-11-01T00:00:00.000Z",
    updatedAt: "2026-11-01T00:00:00.000Z",
    ...overrides,
  };
}

test("short commits are cut for display and ordinary versions stay whole", () => {
  assert.equal(shortCommit("a1b2c3d4e5f6a7b8c9d0"), "a1b2c3d");
  assert.equal(shortCommit("v2.1.0"), "v2.1.0");
  assert.equal(shortCommit(null), null);
  assert.equal(shortCommit("   "), null);
});

test("stale readings are honest and an unread environment is never stale", () => {
  const now = Date.parse("2026-11-13T12:00:00.000Z");
  assert.equal(environmentIsStale("2026-11-13T11:50:00.000Z", now), false);
  assert.equal(
    environmentIsStale("2026-11-13T11:00:00.000Z", now, ENVIRONMENT_STALE_AFTER_MS),
    true,
  );
  assert.equal(environmentIsStale(null, now), false);
  assert.equal(environmentIsStale("not a date", now), true);
});

test("state lines name the deployed identity and health without inventing either", () => {
  assert.equal(environmentStateLine(state()), "a1b2c3d · healthy");
  assert.equal(
    environmentStateLine(state({ source: "unknown", health: "unknown", version: null, commit: null })),
    "No deployed version · state unknown",
  );
  assert.equal(
    environmentStateLine(state({ health: "degraded", commit: null })),
    "1.4.0 · degraded",
  );
});

test("an environment summary marks unknown and stale instead of hiding them", () => {
  assert.equal(environmentSummary(environment()), "Production · a1b2c3d · healthy");
  assert.equal(
    environmentSummary(environment({ state: state({ stale: true }) })),
    "Production · a1b2c3d · healthy · stale",
  );
  assert.equal(
    environmentSummary(environment({ state: state({ source: "unknown", health: "unknown" }) })),
    "Production · state unknown",
  );
});

test("the candidate label says there is nothing ready rather than showing a blank", () => {
  const candidate: ReleaseCandidateView = {
    version: "a1b2c3d",
    commit: "a1b2c3d4e5f6",
    source: "repository",
    detectedAt: "2026-11-13T10:00:00.000Z",
    features: [],
  };
  assert.equal(candidateLabel(candidate), "a1b2c3d");
  assert.equal(
    candidateLabel({ ...candidate, version: null, commit: null, source: "unknown" }),
    "No merged change is ready",
  );
});

test("a blocker line pairs what is wrong with why", () => {
  const blocker: EnvironmentBlocker = {
    kind: "flag",
    key: "new-checkout",
    label: "Feature flag new-checkout is off",
    detail: "Turn it on in the provider before releasing.",
  };
  assert.equal(
    environmentBlockerLine(blocker),
    "Feature flag new-checkout is off: Turn it on in the provider before releasing.",
  );
});

test("release confirmation must name the environment and version the user saw", () => {
  const base = {
    environmentName: "Production",
    version: "a1b2c3d",
    confirmEnvironment: "Production",
    confirmVersion: "a1b2c3d",
    confirmed: true,
  };
  assert.equal(releaseConfirmationIssue(base), null);
  assert.match(
    releaseConfirmationIssue({ ...base, confirmed: false }) ?? "",
    /confirm the release/i,
  );
  assert.match(
    releaseConfirmationIssue({ ...base, confirmEnvironment: "production" }) ?? "",
    /environment name/i,
  );
  // Surrounding whitespace is forgiven; a different name is not.
  assert.equal(releaseConfirmationIssue({ ...base, confirmEnvironment: " Production " }), null);
  assert.match(
    releaseConfirmationIssue({ ...base, confirmEnvironment: "Staging" }) ?? "",
    /environment name/i,
  );
  assert.match(releaseConfirmationIssue({ ...base, confirmVersion: "v1.4.0" }) ?? "", /version/i);
});

test("releases sort newest first with a stable tie-break", () => {
  const rows = [
    { id: "rel_b", createdAt: "2026-11-13T10:00:00.000Z" },
    { id: "rel_a", createdAt: "2026-11-13T10:00:00.000Z" },
    { id: "rel_c", createdAt: "2026-11-13T11:00:00.000Z" },
  ];
  assert.deepEqual(
    sortReleases(rows).map((row) => row.id),
    ["rel_c", "rel_a", "rel_b"],
  );
});

test("a release flow reads as one line naming its source and branch", async () => {
  const { releaseFlowLine } = await import("./environments");
  assert.equal(
    releaseFlowLine({ readFrom: "tag", tag: "v*", branch: "main", workflow: null, deployment: null }),
    "Release tag · v* · on main",
  );
  assert.equal(
    releaseFlowLine({ readFrom: "deployment", deployment: "production", branch: null, workflow: null, tag: null }),
    "Deployment records · production",
  );
});

test("a release step reads as one line naming its kind, state and detail", async () => {
  const { releaseStepLine } = await import("./environments");
  const step = { kind: "check" as const, name: "Tests", state: "failed" as const, detail: " 2 failed in api/ ", at: "2026-12-09T10:00:00Z" };
  assert.equal(releaseStepLine(step), "Check · Tests: Failed — 2 failed in api/");
  assert.equal(releaseStepLine({ ...step, detail: null }), "Check · Tests: Failed");
});
