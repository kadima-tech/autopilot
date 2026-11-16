import assert from "node:assert/strict";
import test from "node:test";
import Fastify from "fastify";
import type { Db } from "../db";
import { EventStore } from "./store";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { CommandService } from "./commands";
import type { RepoManager } from "./repo-manager";
import {
  createRoutingPolicy,
  getRoutingPolicy,
  listRoutingPolicies,
  loadRoutingSelection,
  resolvePolicyRoute,
  saveRoutingSelection,
  updateRoutingPolicy,
} from "./routing";
import { registerRoutingRoutes } from "../routing-routes";

type Row = Record<string, any>;

function runtimeWithModels(adapter: string, models: string[]) {
  return {
    adapters: [adapter],
    models: models.map((id) => `${adapter}/${id}`),
    harnesses: [
      {
        id: adapter,
        adapter,
        status: "ready",
        models: {
          status: "ok",
          models: models.map((id) => ({ id, label: id })),
          stale: false,
          checkedAt: new Date().toISOString(),
          detail: null,
        },
      },
    ],
  };
}

async function seed(db: Db, options: { models?: string[]; configuration?: Record<string, unknown> } = {}) {
  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout',$1::jsonb)`,
    [JSON.stringify(options.configuration ?? {})],
  );
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, default_branch)
     values ('repo_1','proj_1','web','/tmp/mirror','main')`,
  );
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities)
     values ('rt_1','test','online','token',$1::jsonb)`,
    [JSON.stringify(runtimeWithModels("claude", options.models ?? ["sonnet", "opus"]))],
  );
}

function graph(fallback = "claude/opus", conditionValue = "high") {
  return {
    name: "Checkout routing",
    description: "",
    scopeAccountId: null,
    position: 0,
    nodes: [
      { id: "in", kind: "input.context", label: "Context", config: {}, position: { x: 0, y: 0 } },
      {
        id: "cond",
        kind: "condition.match",
        label: "High risk?",
        config: { attribute: "task.risk", operator: "equals", value: conditionValue },
        position: { x: 200, y: 0 },
      },
      { id: "jev", kind: "select.jev", label: "Jev", config: { eligible: ["claude/opus"] }, position: { x: 400, y: -60 } },
      { id: "target", kind: "model.target", label: "Target", config: {}, position: { x: 600, y: -60 } },
      { id: "fb", kind: "model.fallback", label: "Fallback", config: { model: fallback }, position: { x: 400, y: 120 } },
    ],
    edges: [
      { id: "e1", fromNode: "in", fromPort: "next", toNode: "cond", toPort: "in" },
      { id: "e2", fromNode: "cond", fromPort: "match", toNode: "jev", toPort: "in" },
      { id: "e3", fromNode: "jev", fromPort: "selected", toNode: "target", toPort: "in" },
      { id: "e4", fromNode: "cond", fromPort: "no-match", toNode: "fb", toPort: "in" },
      { id: "e5", fromNode: "jev", fromPort: "none", toNode: "fb", toPort: "in" },
    ],
  };
}

function fakeRepos(): RepoManager {
  return {
    ensureMirror: async () => "/tmp/mirror",
    setRemote: async () => {},
    createWorktree: async () => {},
    homePath: (id: string) => `/tmp/${id}`,
    fetchBase: async () => ({ ref: "refs/heads/main" }),
  } as unknown as RepoManager;
}

async function select(db: Db, policyId: string) {
  const result = await saveRoutingSelection(db, "proj_1", { mode: "policy", policyId });
  assert.equal(result.ok, true, result.ok ? "" : result.error);
}

test("creating a policy uses the shared registry and a live starter graph", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);

  const created = await createRoutingPolicy(db, "proj_1", { name: "Starter" });
  assert.equal(created.ok, true, created.ok ? "" : created.error);
  if (!created.ok) return;
  assert.equal(created.policy.name, "Starter");
  assert.equal(created.policy.nodes.length, 2);
  assert.equal(created.policy.nodes[0]!.kind, "input.context");
  assert.equal(created.policy.nodes[1]!.kind, "model.fallback");
  assert.deepEqual(created.policy.nodes[1]!.config, { model: "claude/sonnet" });
  assert.equal(created.policy.edges.length, 1);
  assert.equal((await listRoutingPolicies(db, "proj_1")).length, 1);
  assert.deepEqual(await loadRoutingSelection(db, "proj_1"), { mode: "automatic", policyId: null });
});

test("a policy is validated before it is saved, with readable reasons", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);

  const broken = graph();
  broken.edges = broken.edges.filter((edge) => edge.fromNode !== "cond" || edge.fromPort !== "no-match");
  const created = await createRoutingPolicy(db, "proj_1", broken);
  assert.equal(created.ok, false);
  assert.match(created.ok ? "" : created.error, /No match.*not connected|output is not connected/);

  const unsupported = graph("claude/retired");
  const rejected = await createRoutingPolicy(db, "proj_1", unsupported);
  assert.equal(rejected.ok, false);
  assert.match(rejected.ok ? "" : rejected.error, /does not currently report "retired"/);
});

test("the selected policy is dry-run against the live catalog with its path", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  const created = await createRoutingPolicy(db, "proj_1", graph());
  assert.equal(created.ok, true, created.ok ? "" : created.error);
  if (!created.ok) return;
  await select(db, created.policy.id);

  const route = await resolvePolicyRoute(db, "proj_1", {
    prompt: "Refactor checkout",
    task: { title: "Refactor checkout", objective: "Remove duplication", risk: "high", projectId: "proj_1" },
  });
  assert.ok(route && !("error" in route));
  if (!route || "error" in route) return;
  assert.equal(route.adapter, "claude");
  assert.equal(route.model, "opus");
  assert.deepEqual(route.nodePath, ["in", "cond", "jev", "target"]);
  assert.equal(route.policyVersion, 1);
  assert.match(route.reasons.join(" "), /first supported/);

  const low = await resolvePolicyRoute(db, "proj_1", {
    prompt: "Refactor checkout",
    task: { title: "Refactor checkout", objective: "Remove duplication", risk: "low", projectId: "proj_1" },
  });
  assert.ok(low && !("error" in low));
  if (low && !("error" in low)) assert.equal(low.model, "opus", "the fallback config is opus here");
});

test("automatic routing is returned as null, and an invalid selection is refused", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  assert.equal(
    await resolvePolicyRoute(db, "proj_1", { prompt: "", task: { title: "", objective: "", risk: "low" } }),
    null,
  );

  const created = await createRoutingPolicy(db, "proj_1", graph());
  assert.equal(created.ok, true);
  if (!created.ok) return;
  const broken = { ...graph(), edges: [] };
  const updated = await updateRoutingPolicy(db, created.policy.id, broken);
  assert.equal(updated.ok, false);

  const missing = await saveRoutingSelection(db, "proj_1", { mode: "policy", policyId: "rpol_nope" });
  assert.equal(missing.ok, false);
  assert.match(missing.ok ? "" : missing.error, /does not belong/);
});

test("a new task records the policy id and node path, and an explicit choice wins", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  const created = await createRoutingPolicy(db, "proj_1", graph());
  assert.equal(created.ok, true, created.ok ? "" : created.error);
  if (!created.ok) return;
  await select(db, created.policy.id);
  const commands = new CommandService(db, new EventStore(db), fakeRepos(), {} as any);

  const result = await commands.execute({
    type: "task.create",
    payload: { projectId: "proj_1", title: "Route me", objective: "Refactor checkout", risk: "high" },
  } as any);
  assert.equal(result.ok, true, result.ok ? "" : result.error);
  const task = await db.one<Row>(`select routing from tasks order by created_at desc limit 1`);
  const routing = typeof task?.routing === "string" ? JSON.parse(task.routing) : task?.routing;
  assert.equal(routing.policy, "project-policy");
  assert.equal(routing.policyId, created.policy.id);
  assert.equal(routing.model, "claude/opus");
  assert.deepEqual(routing.nodePath, ["in", "cond", "jev", "target"]);

  const explicit = await commands.execute({
    type: "task.create",
    payload: {
      projectId: "proj_1",
      title: "Explicit",
      objective: "Use sonnet",
      risk: "high",
      adapter: "claude",
      model: "sonnet",
    },
  } as any);
  assert.equal(explicit.ok, true, explicit.ok ? "" : explicit.error);
  const explicitTask = await db.one<Row>(`select routing from tasks order by created_at desc limit 1`);
  const explicitRouting =
    typeof explicitTask?.routing === "string" ? JSON.parse(explicitTask.routing) : explicitTask?.routing;
  assert.equal(explicitRouting.policy, "explicit");
  assert.equal(explicitRouting.overridden, true);
  assert.equal(explicitRouting.model, "claude/sonnet");
});

test("a running workstream keeps the model it started with when the policy changes", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  const first = await createRoutingPolicy(db, "proj_1", graph("claude/opus"));
  assert.equal(first.ok, true, first.ok ? "" : first.error);
  if (!first.ok) return;
  await select(db, first.policy.id);
  const commands = new CommandService(db, new EventStore(db), fakeRepos(), {} as any);
  const started = await commands.execute({
    type: "task.create",
    payload: { projectId: "proj_1", title: "Keep model", objective: "Refactor checkout", risk: "high" },
  } as any);
  assert.equal(started.ok, true, started.ok ? "" : started.error);
  if (!started.ok) return;
  const startedModel = String((started.result as Row).model);
  await db.rows(`update runs set status = 'completed', finished_at = now()`);

  // Change the project's fallback to sonnet; the existing workstream must not
  // be re-routed by the edit.
  const second = await createRoutingPolicy(db, "proj_1", graph("claude/sonnet"));
  assert.equal(second.ok, true, second.ok ? "" : second.error);
  if (!second.ok) return;
  await select(db, second.policy.id);

  const followUp = await commands.execute({
    type: "workstream.message",
    payload: { workstreamId: String((started.result as Row).workstreamId), text: "Keep going" },
  } as any);
  assert.equal(followUp.ok, true, followUp.ok ? "" : followUp.error);
  const latest = await db.one<Row>(
    `select model from runs order by created_at desc limit 1`,
  );
  assert.equal(String(latest?.model), startedModel);
  assert.equal(String(latest?.model), "claude/opus");
});

test("the routing HTTP surface validates, dry-runs and saves the selection", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  const app = Fastify();
  registerRoutingRoutes(app, db);
  t.after(() => app.close());
  await app.ready();

  const kinds = await app.inject({ method: "GET", url: "/api/routing/node-kinds" });
  assert.equal(kinds.statusCode, 200);
  const ids = kinds.json().nodeKinds.map((kind: Row) => kind.id);
  assert.ok(ids.includes("condition.match"));
  assert.ok(ids.includes("select.jev"));
  assert.ok(ids.includes("model.target"));
  assert.ok(ids.includes("model.fallback"));

  const created = await app.inject({
    method: "POST",
    url: "/api/routing/policies",
    payload: { projectId: "proj_1", policy: graph() },
  });
  assert.equal(created.statusCode, 200, created.body);
  const policy = created.json().policy;
  assert.equal(policy.version, 1);

  const report = await app.inject({
    method: "POST",
    url: "/api/routing/policies/validate",
    payload: { projectId: "proj_1", policy: { ...graph(), edges: [] } },
  });
  assert.equal(report.statusCode, 200);
  assert.equal(report.json().ok, false);
  assert.ok(report.json().errors.some((error: Row) => error.code === "port-unconnected"));

  const dry = await app.inject({
    method: "POST",
    url: "/api/routing/policies/dry-run",
    payload: {
      projectId: "proj_1",
      policy,
      sample: { prompt: "Refactor", task: { title: "Refactor", objective: "", risk: "high" } },
    },
  });
  assert.equal(dry.statusCode, 200, dry.body);
  assert.equal(dry.json().ok, true);
  assert.equal(dry.json().qualifiedModel, "claude/opus");
  assert.deepEqual(dry.json().path.map((step: Row) => step.nodeId), ["in", "cond", "jev", "target"]);

  const selection = await app.inject({
    method: "PUT",
    url: "/api/routing/selection",
    payload: { projectId: "proj_1", selection: { mode: "policy", policyId: policy.id } },
  });
  assert.equal(selection.statusCode, 200, selection.body);
  assert.deepEqual(selection.json().selection, { mode: "policy", policyId: policy.id });

  const listed = await app.inject({ method: "GET", url: "/api/routing/policies?projectId=proj_1" });
  assert.equal(listed.statusCode, 200);
  assert.equal(listed.json().policies.length, 1);
  assert.equal(listed.json().selection.policyId, policy.id);

  // Deleting the selected policy is refused.
  const deleted = await app.inject({ method: "DELETE", url: `/api/routing/policies/${policy.id}` });
  assert.equal(deleted.statusCode, 400);
  assert.match(deleted.json().error, /selected route/);
});
