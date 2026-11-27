// Routing (docs/api/routing.yaml) against the running API.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import test from "node:test";
import { RUNTIME_PUBLIC_KEY_PREFIX, runtimeFingerprint } from "@autopilot/contracts";
import { contract } from "./harness";

/**
 * The live catalog is what online runtimes report, and a policy can only name
 * a model in it. So the seeded runtime says hello over the worker socket, as a
 * worker would, reporting one harness with two models.
 */
async function connectRuntime(base: string): Promise<WebSocket> {
  const publicKey = RUNTIME_PUBLIC_KEY_PREFIX + randomBytes(32).toString("base64url");
  const socket = new WebSocket(`${base.replace(/^http/, "ws")}/api/worker`);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = reject;
  });
  const ready = new Promise<void>((resolve, reject) => {
    socket.onmessage = (event) => {
      const message = JSON.parse(String(event.data));
      if (message.type === "hello.ok") resolve();
      else if (message.type === "error") reject(new Error(message.message));
    };
  });
  socket.send(
    JSON.stringify({
      type: "hello",
      runtimeId: "rt_local",
      token: "dev-local-token",
      name: "contract-runtime",
      host: "localhost",
      os: "linux",
      arch: "x64",
      publicKey,
      fingerprint: runtimeFingerprint(publicKey),
      capabilities: {
        adapters: ["claude"],
        harnesses: [
          {
            id: "claude",
            adapter: "claude",
            models: { status: "ok", models: [{ id: "sonnet", label: "Sonnet", default: true }, { id: "opus", label: "Opus" }] },
          },
        ],
      },
    }),
  );
  await ready;
  return socket;
}

function graph(model: string) {
  return {
    nodes: [
      { id: "in", kind: "input.context", label: "Context", config: {}, position: { x: 40, y: 60 } },
      { id: "risk", kind: "condition.risk", label: "Risky?", config: { risks: ["high", "critical"] }, position: { x: 200, y: 60 } },
      { id: "big", kind: "model.fallback", label: "Big", config: { model: "claude/opus" }, position: { x: 380, y: 0 } },
      { id: "fb", kind: "model.fallback", label: "Fallback", config: { model }, position: { x: 380, y: 120 } },
    ],
    edges: [
      { id: "e1", fromNode: "in", fromPort: "next", toNode: "risk", toPort: "in" },
      { id: "e2", fromNode: "risk", fromPort: "match", toNode: "big", toPort: "in" },
      { id: "e3", fromNode: "risk", fromPort: "no-match", toNode: "fb", toPort: "in" },
    ],
  };
}

test("routing routes answer as documented", async (t) => {
  const api = await contract(t, ["routing"]);
  const projectId = "proj_notes";

  // With no runtime online the catalog is empty, so a starter policy has no model.
  assert.equal((await api.call("post", "/api/routing/policies", { body: { projectId, name: "Too early" } })).status, 400);

  const runtime = await connectRuntime(api.api.base);
  t.after(() => runtime.close());

  assert.equal((await api.call("get", "/api/routing/node-kinds")).status, 200);
  const catalog = await api.call("get", "/api/routing/catalog", { query: { projectId } });
  assert.equal(catalog.status, 200);
  assert.equal(catalog.body.catalog[0].adapter, "claude");
  assert.equal((await api.call("get", "/api/routing/catalog", {})).status, 400);
  assert.equal((await api.call("get", "/api/routing/catalog", { query: { projectId: "nope" } })).status, 404);

  // Validate and dry-run drafts.
  const policy = { name: "Risky work", ...graph("claude/sonnet") };
  const validated = await api.call("post", "/api/routing/policies/validate", { body: { projectId, policy } });
  assert.equal(validated.status, 200);
  assert.equal(validated.body.ok, true, JSON.stringify(validated.body.errors));
  assert.equal((await api.call("post", "/api/routing/policies/validate", { body: { projectId: "nope", policy: {} } })).status, 200);
  assert.equal((await api.call("post", "/api/routing/policies/validate", { body: {} })).status, 400);
  const sample = { prompt: "Fix the login bug", task: { title: "Login", objective: "Users can sign in", risk: "high" } };
  const dryRun = await api.call("post", "/api/routing/policies/dry-run", { body: { projectId, policy, sample } });
  assert.equal(dryRun.status, 200);
  assert.equal(dryRun.body.qualifiedModel, "claude/opus");
  assert.equal((await api.call("post", "/api/routing/policies/dry-run", { body: { policy } })).status, 400);

  // Create: a full graph, then the flat form with the starter graph.
  const created = await api.call("post", "/api/routing/policies", { body: { projectId, policy } });
  assert.equal(created.status, 200);
  const id: string = created.body.policy.id;
  const starter = await api.call("post", "/api/routing/policies", { body: { projectId, name: "Starter" } });
  assert.equal(starter.status, 200);
  assert.equal(starter.body.policy.position, 1);

  assert.equal((await api.call("get", "/api/routing/policies/{id}", { params: { id } })).status, 200);
  assert.equal((await api.call("get", "/api/routing/policies/{id}", { params: { id: "rpol_missing" } })).status, 404);
  assert.equal((await api.call("get", "/api/routing/policies", { query: { projectId } })).status, 200);
  assert.equal((await api.call("get", "/api/routing/policies", {})).status, 400);
  assert.equal((await api.call("get", "/api/routing/policies", { query: { projectId: "nope" } })).status, 404);

  // Update: a new version, and a graph on a harness the catalog does not have.
  const updated = await api.call("put", "/api/routing/policies/{id}", { params: { id }, body: { policy: { name: "Renamed", ...graph("claude/opus") } } });
  assert.equal(updated.status, 200);
  assert.equal(updated.body.policy.version, 2);
  assert.equal((await api.call("put", "/api/routing/policies/{id}", { params: { id }, body: { policy: graph("ghost/x") } })).status, 400);

  // Selection: choose the policy; then it cannot be archived until automatic is chosen again.
  assert.equal((await api.call("put", "/api/routing/selection", { body: { projectId, selection: { mode: "policy", policyId: id } } })).status, 200);
  assert.equal((await api.call("put", "/api/routing/selection", { body: { projectId, selection: { mode: "policy" } } })).status, 400);
  const selection = await api.call("get", "/api/routing/selection", { query: { projectId } });
  assert.equal(selection.status, 200);
  assert.equal(selection.body.selection.policyId, id);
  assert.equal((await api.call("get", "/api/routing/selection", {})).status, 400);
  assert.equal((await api.call("get", "/api/routing/selection", { query: { projectId: "nope" } })).status, 404);
  assert.equal((await api.call("delete", "/api/routing/policies/{id}", { params: { id } })).status, 400);
  assert.equal((await api.call("put", "/api/routing/selection", { body: { projectId, selection: { mode: "automatic" } } })).status, 200);
  assert.equal((await api.call("delete", "/api/routing/policies/{id}", { params: { id } })).status, 200);

  api.done();
});
