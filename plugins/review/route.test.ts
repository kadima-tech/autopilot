import assert from "node:assert/strict";
import test from "node:test";
import { ReviewDecisionRecordSchema, type ReviewDecisionRecord, type ReviewSignal } from "./model";
import { defaultReviewPolicy, type ReviewPolicy } from "./policy";
import { routeReview } from "./route";

const now = "2026-11-24T00:00:00.000Z";

function step(signal: ReviewSignal, policy: Partial<ReviewPolicy> = {}, prior?: ReviewDecisionRecord) {
  return routeReview({
    projectId: "prj_1",
    policy: { ...defaultReviewPolicy(), ...policy },
    signal,
    prior,
    now,
    id: "rec_1",
  });
}

function ready(paths: string[], ci?: "red" | "green" | "pending" | "none"): ReviewSignal {
  return { kind: "package_ready", package: { id: "pr_1", title: "Docs", paths, ...(ci ? { ci } : {}) } };
}

test("low and medium risk are handed to the review agent and not merged yet", () => {
  for (const paths of [["README.md"], ["src/app.ts"]]) {
    const result = step(ready(paths));
    assert.equal(result.state, "agent_review");
    assert.equal(result.action, "route_agent");
    assert.equal(result.merge, false);
    assert.equal(result.boardStatus, "in_review");
    assert.equal(ReviewDecisionRecordSchema.safeParse(result).success, true);
  }
});

test("high risk goes to a person and is not merged", () => {
  const result = step(ready(["src/auth/login.ts"], "green"));
  assert.equal(result.state, "human_review");
  assert.equal(result.action, "route_human");
  assert.equal(result.merge, false);
  assert.equal(result.risk, "high");
  assert.match(result.summary, /not auto-merged/);
});

test("automatic review off sends every change to a person", () => {
  const result = step(ready(["README.md"], "green"), { enabled: false });
  assert.equal(result.state, "human_review");
  assert.equal(result.merge, false);
  assert.match(result.summary, /off for this project/);
});

test("red CI parks the package for the CI node, including a high-risk one", () => {
  const low = step(ready(["README.md"], "red"));
  assert.equal(low.state, "waiting_on_ci");
  assert.equal(low.action, "wait_for_ci");
  assert.equal(low.merge, false);
  const high = step({ kind: "ci", status: "red", scope: "main", package: { id: "pr_1", paths: ["src/auth/login.ts"] } });
  assert.equal(high.state, "waiting_on_ci");
  assert.equal(high.merge, false);
});

test("a verified approval merges low and medium risk only when CI is green", () => {
  for (const paths of [["README.md"], ["src/app.ts"]]) {
    const result = step({
      kind: "verdict",
      package: { id: "pr_1", paths, ci: "green" },
      verdict: { outcome: "approve", summary: "Looks right.", verified: true },
    });
    assert.equal(result.state, "merged");
    assert.equal(result.action, "approve_and_merge");
    assert.equal(result.merge, true);
    assert.equal(result.boardStatus, "done");
    assert.equal(result.verified, true);
  }
});

test("an approval that did not run the app does not pass", () => {
  const result = step({
    kind: "verdict",
    package: { id: "pr_1", paths: ["README.md"], ci: "green" },
    verdict: { outcome: "approve", summary: "Looks right.", verified: false },
  });
  assert.equal(result.state, "human_review");
  assert.equal(result.merge, false);
  assert.match(result.summary, /app was run/);
});

test("the agent can request changes or leave a comment without merging", () => {
  const changes = step({
    kind: "verdict",
    package: { id: "pr_1", paths: ["src/app.ts"], ci: "green" },
    verdict: { outcome: "request_changes", summary: "The empty state is wrong.", verified: true },
  });
  assert.equal(changes.state, "changes_requested");
  assert.equal(changes.merge, false);
  assert.match(changes.summary, /empty state/);
  const comment = step({
    kind: "verdict",
    package: { id: "pr_1", paths: ["src/app.ts"] },
    verdict: { outcome: "comment", summary: "Nice split.", verified: true },
  });
  assert.equal(comment.state, "commented");
  assert.equal(comment.merge, false);
});

test("a high-risk approval is not accepted from the agent", () => {
  const result = step({
    kind: "verdict",
    package: { id: "pr_1", paths: ["package.json"], ci: "green" },
    verdict: { outcome: "approve", summary: "Fine.", verified: true },
  });
  assert.equal(result.state, "human_review");
  assert.equal(result.merge, false);
});

test("auto-merge off records the approval and does not merge", () => {
  const result = step(
    {
      kind: "verdict",
      package: { id: "pr_1", paths: ["README.md"], ci: "green" },
      verdict: { outcome: "approve", summary: "Fine.", verified: true },
    },
    { autoMerge: false },
  );
  assert.equal(result.state, "approved");
  assert.equal(result.action, "approve");
  assert.equal(result.merge, false);
});

test("a running CI check holds an approval until a green signal", () => {
  const held = step({
    kind: "verdict",
    package: { id: "pr_1", paths: ["README.md"], ci: "pending" },
    verdict: { outcome: "approve", summary: "Fine.", verified: true },
  });
  assert.equal(held.state, "approved");
  assert.equal(held.merge, false);
  const released = step(
    { kind: "ci", status: "green", scope: "pull_request", package: { id: "pr_1", paths: ["README.md"] } },
    {},
    held,
  );
  assert.equal(released.state, "merged");
  assert.equal(released.merge, true);
});

test("green CI after a red signal hands a low-risk package to the agent", () => {
  const parked = step(ready(["README.md"], "red"));
  const released = step(
    { kind: "ci", status: "green", scope: "pull_request", package: { id: "pr_1", paths: ["README.md"] } },
    {},
    parked,
  );
  assert.equal(released.state, "agent_review");
  assert.equal(released.merge, false);
});

test("green CI after a red signal sends high risk to a person", () => {
  const parked = step(ready(["src/auth/login.ts"], "red"));
  const released = step(
    { kind: "ci", status: "green", scope: "pull_request", package: { id: "pr_1", paths: ["src/auth/login.ts"] } },
    {},
    parked,
  );
  assert.equal(released.state, "human_review");
  assert.equal(released.merge, false);
});

test("a person's approval is recorded and does not merge", () => {
  const result = step({
    kind: "human",
    package: { id: "pr_1", paths: ["src/auth/login.ts"] },
    outcome: "approve",
    summary: "I read it.",
  });
  assert.equal(result.state, "approved");
  assert.equal(result.merge, false);
  assert.equal(result.verified, false);
  const changes = step({
    kind: "human",
    package: { id: "pr_1", paths: ["README.md"] },
    outcome: "request_changes",
    summary: "Reword the title.",
  });
  assert.equal(changes.state, "changes_requested");
  assert.equal(changes.merge, false);
});

test("a new push is classified again and does not keep an earlier merge", () => {
  const merged = step({
    kind: "verdict",
    package: { id: "pr_1", paths: ["README.md"], ci: "green" },
    verdict: { outcome: "approve", summary: "Fine.", verified: true },
  });
  assert.equal(merged.state, "merged");
  const again = step(ready(["src/auth/login.ts"], "green"), {}, merged);
  assert.equal(again.state, "human_review");
  assert.equal(again.merge, false);
  assert.equal(again.risk, "high");
});

test("a signal after a merge does not merge again", () => {
  const merged = step({
    kind: "verdict",
    package: { id: "pr_1", paths: ["README.md"], ci: "green" },
    verdict: { outcome: "approve", summary: "Fine.", verified: true },
  });
  const later = step(
    { kind: "ci", status: "red", scope: "main", package: { id: "pr_1", paths: ["README.md"] } },
    {},
    merged,
  );
  assert.equal(later.state, "merged");
  assert.equal(later.action, "hold");
  assert.equal(later.merge, false);
});

test("the record keeps the classification with the decision", () => {
  const result = step(ready(["README.md", "src/auth/login.ts"]));
  assert.equal(result.risk, "high");
  assert.equal(result.packageId, "pr_1");
  assert.equal(result.projectId, "prj_1");
  assert.equal(result.at, now);
  assert.ok(result.reasons.some((reason) => reason.ruleId === "auth" && reason.paths.includes("src/auth/login.ts")));
});
