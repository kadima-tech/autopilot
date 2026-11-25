import assert from "node:assert/strict";
import test from "node:test";
import type { PluginStorage } from "@autopilot/plugin-api";
import { reviewWorkflowEvent, signalFromWorkflowEvent, type ReviewEmission } from "./events";
import { saveReviewPolicy } from "./events";

function memory(): PluginStorage {
  const data = new Map<string, Map<string, unknown>>();
  const bucket = (collection: string) => {
    let found = data.get(collection);
    if (!found) {
      found = new Map();
      data.set(collection, found);
    }
    return found;
  };
  return {
    async get(collection, key) {
      return bucket(collection).get(key) ?? null;
    },
    async put(collection, key, value) {
      bucket(collection).set(key, value);
    },
    async delete(collection, key) {
      bucket(collection).delete(key);
    },
    async list(collection) {
      return [...bucket(collection).entries()].map(([key, value]) => ({ key, value }));
    },
  };
}

async function run(event: string, payload: Record<string, unknown>, storage = memory(), prior?: { storage: PluginStorage }) {
  const emitted: ReviewEmission[] = [];
  const result = await reviewWorkflowEvent({
    event,
    projectId: "prj_1",
    payload,
    storage: prior?.storage ?? storage,
    sourceNodeId: "review",
    now: "2026-11-24T00:00:00.000Z",
    emit: async (published) => {
      emitted.push(published);
    },
  });
  return { result, emitted, storage: prior?.storage ?? storage };
}

test("pull request events become a package, and CI events keep red or green", () => {
  const opened = signalFromWorkflowEvent("pr.opened", { id: "pr_1", paths: ["README.md"] });
  assert.equal("kind" in opened && opened.kind, "package_ready");
  const updated = signalFromWorkflowEvent("pr.updated", {
    packageId: "pr_1",
    paths: ["src/app.ts"],
    verdict: { outcome: "approve", summary: "Ran it.", verified: true },
  });
  assert.equal("kind" in updated && updated.kind, "verdict");
  const ci = signalFromWorkflowEvent("ci.status_changed", { id: "pr_1", paths: ["README.md"], status: "red", scope: "main" });
  assert.deepEqual(ci, {
    kind: "ci",
    status: "red",
    scope: "main",
    package: { id: "pr_1", paths: ["README.md"], ci: "red" },
  });
  assert.equal("error" in signalFromWorkflowEvent("pr.opened", { paths: ["README.md"] }), true);
  assert.equal("error" in signalFromWorkflowEvent("ci.status_changed", { id: "pr_1", status: "pending" }), true);
});

test("an opened low-risk pull request is handed to the agent and announces the state", async () => {
  const { result, emitted } = await run("pr.opened", { id: "pr_1", paths: ["README.md"] });
  assert.equal("state" in result && result.state, "agent_review");
  assert.equal("merge" in result && result.merge, false);
  assert.equal(emitted.length, 1);
  assert.equal(emitted[0]?.type, "work.state_changed");
  assert.equal(emitted[0]?.sourceNodeId, "review");
  assert.equal(emitted[0]?.payload.state, "agent_review");
});

test("red CI holds every risk, including a high-risk change, before a person sees it", async () => {
  const { result } = await run("ci.status_changed", { id: "pr_1", paths: ["src/auth/login.ts"], status: "red" });
  assert.equal("state" in result && result.state, "waiting_on_ci");
  assert.equal("merge" in result && result.merge, false);
});

test("an approval that did not record an app run goes to a person", async () => {
  const { result } = await run("pr.updated", {
    id: "pr_1",
    paths: ["README.md"],
    ci: "green",
    verdict: { outcome: "approve", summary: "Looks fine.", verified: false },
  });
  assert.equal("state" in result && result.state, "human_review");
  assert.equal("merge" in result && result.merge, false);
});

test("a verified approval of a low-risk change merges, and a later push is classified again", async () => {
  const storage = memory();
  const first = await run(
    "pr.updated",
    { id: "pr_1", paths: ["README.md"], ci: "green", verdict: { outcome: "approve", summary: "Ran the app.", verified: true } },
    storage,
  );
  assert.equal("state" in first.result && first.result.state, "merged");
  assert.equal("merge" in first.result && first.result.merge, true);
  const again = await run("pr.updated", { id: "pr_1", paths: ["src/auth/login.ts"], ci: "green" }, storage);
  assert.equal("state" in again.result && again.result.state, "human_review");
  assert.equal("risk" in again.result && again.result.risk, "high");
  assert.equal("merge" in again.result && again.result.merge, false);
});

test("green CI after a verified approval merges, and auto-merge can be turned off", async () => {
  const storage = memory();
  const held = await run(
    "pr.updated",
    { id: "pr_1", paths: ["src/app.ts"], ci: "pending", verdict: { outcome: "approve", summary: "Ran it.", verified: true } },
    storage,
  );
  assert.equal("state" in held.result && held.result.state, "approved");
  const released = await run("ci.status_changed", { id: "pr_1", paths: ["src/app.ts"], status: "green" }, storage);
  assert.equal("state" in released.result && released.result.state, "merged");

  await saveReviewPolicy(storage, "prj_1", { autoMerge: false });
  const kept = await run(
    "pr.updated",
    { id: "pr_2", paths: ["README.md"], verdict: { outcome: "approve", summary: "Ran it.", verified: true } },
    storage,
  );
  assert.equal("state" in kept.result && kept.result.state, "approved");
  assert.equal("merge" in kept.result && kept.result.merge, false);
});

test("a payload without a package id is refused and emits nothing", async () => {
  const { result, emitted } = await run("pr.opened", { paths: ["README.md"] });
  assert.deepEqual(result, { ok: false, error: "A review event needs a package id." });
  assert.equal(emitted.length, 0);
});

test("the payload the platform publishes for an opened change is a review package", async () => {
  const { changeEventPayload } = await import("../../apps/api/src/domain/workflow-dispatch");
  const payload = changeEventPayload({
    workstreamId: "ws_1", taskId: "ptask_1", repositoryId: "repo_1", remoteUrl: "https://github.com/a/b.git",
    provider: "github", number: 7, url: "https://github.com/a/b/pull/7", title: "T", head: "h", base: "main", paths: ["a.ts"],
  });
  assert.equal(payload.id, "repo_1#7");
  const signal = signalFromWorkflowEvent("pr.opened", payload);
  assert.equal("error" in signal, false);
});
