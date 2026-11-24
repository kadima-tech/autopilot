import assert from "node:assert/strict";
import test from "node:test";
import { reviewLease, scriptedReviewRunner, scriptedReviewVerdict } from "./agent";
import type { ChangeForge, ChangeRef } from "./act";
import { defaultReviewPolicy } from "./policy";
import { reviewWorkflowEvent } from "./events";
import type { PluginStorage } from "@autopilot/plugin-api";
import type { ReviewTurnResult } from "./agent";

const change: ChangeRef = { slug: "acme/app", remoteUrl: "git@github.com:acme/app.git", number: 7, sha: "abc" };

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

function forge(overrides: Partial<ChangeForge> = {}): ChangeForge & { comments: string[]; merges: ChangeRef[] } {
  const comments: string[] = [];
  const merges: ChangeRef[] = [];
  return {
    comments,
    merges,
    async read() {
      return { diff: "diff --git a/README.md b/README.md\n+hello\n", change };
    },
    async comment(_change, body) {
      comments.push(body);
    },
    async merge(target) {
      merges.push(target);
      return { sha: "mergedsha", message: "merged" };
    },
    ...overrides,
  };
}

test("the review lease comes from the container, not a chat surface", () => {
  const lease = reviewLease();
  assert.equal(lease.surface, "autopilot.review/agent");
  assert.equal(lease.workspace, "scratch");
  assert.equal(lease.activity, "intent-only");
});

test("the scripted turn requests changes when the diff is unfinished, and approves a recorded app run", () => {
  const changes = scriptedReviewVerdict({ diff: "FIXME: later", paths: ["src/app.ts"], risk: "medium" });
  assert.equal(changes.outcome, "request_changes");
  assert.equal(changes.verified, false);
  assert.ok(changes.comments[0]?.includes("FIXME"));
  const approved = scriptedReviewVerdict({ diff: "App run: passed\n+docs", paths: ["README.md"], risk: "low" });
  assert.equal(approved.outcome, "approve");
  assert.equal(approved.verified, true);
});

test("agent_review runs the turn, and request-changes posts feedback and emits ticket.ready", async () => {
  const gate = forge({
    async read() {
      return { diff: "FIXME: later\n", change };
    },
  });
  const emitted: Array<{ type: string; payload: Record<string, unknown> }> = [];
  const result = await reviewWorkflowEvent({
    event: "pr.opened",
    projectId: "prj_1",
    payload: { id: "pr_1", paths: ["src/app.ts"], ci: "green", number: 7 },
    storage: memory(),
    sourceNodeId: "review",
    now: "2026-11-24T00:00:00.000Z",
    forge: gate,
    agent: scriptedReviewRunner(),
    emit: async (event) => {
      emitted.push(event);
    },
  });
  assert.equal("state" in result && result.state, "changes_requested");
  assert.equal("merge" in result && result.merge, false);
  assert.equal(gate.merges.length, 0);
  assert.match(gate.comments[0] ?? "", /FIXME/);
  assert.equal(emitted.some((event) => event.type === "ticket.ready"), true);
  assert.equal(emitted.some((event) => event.type === "work.state_changed"), true);
});

test("a verified approval with green CI merges through the forge", async () => {
  const gate = forge();
  const result = await reviewWorkflowEvent({
    event: "pr.opened",
    projectId: "prj_1",
    payload: { id: "pr_1", paths: ["README.md"], ci: "green", number: 7 },
    storage: memory(),
    now: "2026-11-24T00:00:00.000Z",
    forge: gate,
    agent: {
      async review(): Promise<ReviewTurnResult> {
        return { outcome: "approve", summary: "Ran the app.", verified: true, comments: [] };
      },
    },
    emit: async () => {},
  });
  assert.equal("state" in result && result.state, "merged");
  assert.equal("merge" in result && result.merge, true);
  assert.equal(gate.merges[0]?.number, 7);
  assert.match("summary" in result ? result.summary : "", /mergedsha/);
});

test("a forge error on merge fails closed to a person and does not claim a merge", async () => {
  const gate = forge({
    async merge() {
      throw new Error("required check failed");
    },
  });
  const result = await reviewWorkflowEvent({
    event: "pr.updated",
    projectId: "prj_1",
    payload: {
      id: "pr_1",
      paths: ["README.md"],
      ci: "green",
      number: 7,
      verdict: { outcome: "approve", summary: "Ran the app.", verified: true },
    },
    storage: memory(),
    now: "2026-11-24T00:00:00.000Z",
    forge: gate,
    agent: scriptedReviewRunner(),
    emit: async () => {},
  });
  assert.equal("state" in result && result.state, "human_review");
  assert.equal("merge" in result && result.merge, false);
  assert.match("summary" in result ? result.summary : "", /required check failed/);
});

test("turning auto-merge off leaves an approval unmerged", async () => {
  const gate = forge();
  const storage = memory();
  await storage.put("policies", "prj_1", { ...defaultReviewPolicy(), autoMerge: false });
  const result = await reviewWorkflowEvent({
    event: "pr.opened",
    projectId: "prj_1",
    payload: { id: "pr_1", paths: ["README.md"], ci: "green", number: 7 },
    storage,
    now: "2026-11-24T00:00:00.000Z",
    forge: gate,
    agent: {
      async review(): Promise<ReviewTurnResult> {
        return { outcome: "approve", summary: "Ran the app.", verified: true, comments: [] };
      },
    },
    emit: async () => {},
  });
  assert.equal("merge" in result && result.merge, false);
  assert.equal(gate.merges.length, 0);
});
