import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../db";
import { EventStore } from "./store";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { CommandService } from "./commands";
import { withProjectRoutingSelection } from "@autopilot/contracts";
import { resolvePolicyRoute } from "./routing";
import { fakeRepos } from "./testing";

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

let policies = 0;

/**
 * A stored policy, written as the Rust server's routing routes write one
 * (apps/server/src/domain/routing.rs); this module only reads it.
 */
async function storePolicy(db: Db, policy: ReturnType<typeof graph>): Promise<string> {
  const id = `rpol_${String(++policies).padStart(10, "0")}`;
  await db.rows(
    `insert into routing_policies (id, project_id, name, description, position, definition)
     values ($1, 'proj_1', $2, $3, $4, $5::jsonb)`,
    [id, policy.name, policy.description, policy.position, JSON.stringify({ nodes: policy.nodes, edges: policy.edges })],
  );
  return id;
}

async function select(db: Db, policyId: string) {
  const project = await db.one<Row>(`select configuration from projects where id = 'proj_1'`);
  const configuration = withProjectRoutingSelection(project?.configuration, { mode: "policy", policyId });
  await db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [JSON.stringify(configuration)]);
}

test("the selected policy is dry-run against the live catalog with its path", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  const policyId = await storePolicy(db, graph());
  await select(db, policyId);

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

test("automatic routing is returned as null, and a missing or broken selected policy is refused", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  const sample = { prompt: "", task: { title: "", objective: "", risk: "low" } };
  assert.equal(await resolvePolicyRoute(db, "proj_1", sample), null);

  await select(db, "rpol_nope");
  const missing = await resolvePolicyRoute(db, "proj_1", sample);
  assert.match(missing && "error" in missing ? missing.error : "", /no longer exists/);

  await select(db, await storePolicy(db, { ...graph(), edges: [] }));
  const broken = await resolvePolicyRoute(db, "proj_1", sample);
  assert.match(broken && "error" in broken ? broken.error : "", /cannot route this task/);
});

test("a new task records the policy id and node path, and an explicit choice wins", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(() => db.close());
  await seed(db);
  const policyId = await storePolicy(db, graph());
  await select(db, policyId);
  const commands = new CommandService(db, new EventStore(db), fakeRepos(), {} as any);

  const result = await commands.execute({
    type: "task.create",
    payload: { projectId: "proj_1", title: "Route me", objective: "Refactor checkout", risk: "high" },
  } as any);
  assert.equal(result.ok, true, result.ok ? "" : result.error);
  const task = await db.one<Row>(`select routing from tasks order by created_at desc limit 1`);
  const routing = typeof task?.routing === "string" ? JSON.parse(task.routing) : task?.routing;
  assert.equal(routing.policy, "project-policy");
  assert.equal(routing.policyId, policyId);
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
  await select(db, await storePolicy(db, graph("claude/opus")));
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
  await select(db, await storePolicy(db, graph("claude/sonnet")));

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
