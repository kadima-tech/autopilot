import assert from "node:assert/strict";
import test from "node:test";
import {
  AUTOMATIC_ROUTING,
  CONDITION_MATCH,
  FALLBACK,
  INPUT_CONTEXT,
  MODEL_TARGET,
  SELECT_JEV,
  createRoutingRegistry,
  dryRunRoutingPolicy,
  modelSupport,
  projectRoutingSelection,
  registerBuiltInRoutingNodes,
  RoutingNodeRegistry,
  routingCatalogFromEntries,
  validateRoutingPolicy,
  withProjectRoutingSelection,
  type RoutingCatalog,
  type RoutingNode,
  type RoutingNodeKind,
  type RoutingPolicy,
  type RoutingSample,
} from "./routing";

const catalog: RoutingCatalog = routingCatalogFromEntries([
  {
    adapter: "claude",
    status: "ok",
    models: [
      { id: "sonnet", label: "Claude Sonnet" },
      { id: "opus", label: "Claude Opus" },
    ],
  },
  {
    adapter: "codex",
    status: "ok",
    models: [{ id: "o3", label: "o3" }],
  },
]);

const sample: RoutingSample = {
  prompt: "Refactor the checkout state machine",
  task: { title: "Refactor checkout", objective: "Remove the duplicated state", risk: "high", projectId: "proj_1" },
};

function node(id: string, kind: string, config: Record<string, unknown> = {}, x = 0, y = 0): RoutingNode {
  return { id, kind, label: id.toUpperCase(), config, position: { x, y } };
}

/** Input → condition Match → Jev → model target; No match → fallback. */
function branchedPolicy(overrides: Partial<RoutingPolicy> = {}): RoutingPolicy {
  return {
    id: "rpol_1",
    projectId: "proj_1",
    version: 1,
    name: "Checkout routing",
    description: "",
    scopeAccountId: null,
    position: 0,
    nodes: [
      node("in", INPUT_CONTEXT),
      node("cond", CONDITION_MATCH, { attribute: "task.risk", operator: "equals", value: "high" }, 200, 0),
      node("jev", SELECT_JEV, { eligible: ["claude/opus", "codex/o3"] }, 400, -60),
      node("target", MODEL_TARGET, {}, 600, -60),
      node("fallback", FALLBACK, { model: "claude/sonnet" }, 400, 120),
    ],
    edges: [
      { id: "e1", fromNode: "in", fromPort: "next", toNode: "cond", toPort: "in" },
      { id: "e2", fromNode: "cond", fromPort: "match", toNode: "jev", toPort: "in" },
      { id: "e3", fromNode: "jev", fromPort: "selected", toNode: "target", toPort: "in" },
      { id: "e4", fromNode: "cond", fromPort: "no-match", toNode: "fallback", toPort: "in" },
      { id: "e5", fromNode: "jev", fromPort: "none", toNode: "fallback", toPort: "in" },
    ],
    ...overrides,
  };
}

const registry = createRoutingRegistry();
const validate = (policy: RoutingPolicy) => validateRoutingPolicy(policy, registry, { catalog });

test("the built-in registry has the five v1 kinds and the registered proof kind", () => {
  const ids = registry.all().map((kind) => kind.id);
  assert.deepEqual(ids, [INPUT_CONTEXT, CONDITION_MATCH, "condition.risk", SELECT_JEV, MODEL_TARGET, FALLBACK]);
  const condition = registry.get(CONDITION_MATCH)!;
  assert.deepEqual(
    condition.outputs.map((port) => port.label),
    ["Match", "No match"],
  );
  assert.equal(registry.get(INPUT_CONTEXT)!.inputs.length, 0);
  assert.equal(registry.get(MODEL_TARGET)!.terminal, true);
});

test("a kind registered by the caller is evaluated with no engine change", () => {
  const proof: RoutingNodeKind = {
    id: "condition.project",
    label: "Project gate",
    description: "Proof that a further kind only needs registration.",
    category: "condition",
    inputs: [{ id: "in", label: "Context", type: "context" }],
    outputs: [
      { id: "match", label: "Match", type: "context" },
      { id: "no-match", label: "No match", type: "context" },
    ],
    config: [{ key: "projectId", label: "Project", kind: "text", required: true }],
    validateConfig(config) {
      return typeof config.projectId === "string" && config.projectId.trim() ? [] : ["A project id is required."];
    },
    evaluate(input) {
      if (input.value.type !== "context") return { outputs: [] };
      const wanted = String(input.config.projectId ?? "");
      const matched = input.value.context.task.projectId === wanted;
      return {
        outputs: [
          {
            port: matched ? "match" : "no-match",
            value: input.value,
            detail: matched ? "Same project." : "Different project.",
          },
        ],
      };
    },
  };
  const own = registerBuiltInRoutingNodes(new RoutingNodeRegistry());
  own.register(proof);
  assert.equal(own.get("condition.project")!.label, "Project gate");

  const policy = branchedPolicy();
  policy.nodes[1] = node("cond", "condition.project", { projectId: "proj_1" }, 200, 0);
  const result = dryRunRoutingPolicy(policy, own, sample, { catalog });
  assert.equal(result.ok, true, JSON.stringify(result.errors));
  assert.equal(result.qualifiedModel, "claude/opus");
  assert.deepEqual(
    result.path.map((step) => step.nodeId),
    ["in", "cond", "jev", "target"],
  );
  assert.equal(result.path[1]!.portLabel, "Match");
});

test("register rejects duplicate identities", () => {
  const own = createRoutingRegistry();
  assert.throws(
    () =>
      own.register({
        id: INPUT_CONTEXT,
        label: "Again",
        description: "duplicate",
        category: "input",
        inputs: [],
        outputs: [{ id: "next", label: "Context", type: "context" }],
        config: [],
        validateConfig: () => [],
        evaluate: () => ({ outputs: [] }),
      }),
    /already registered/,
  );
});

test("a matching condition takes Match and the Jev slot resolves the first eligible live model", () => {
  const result = dryRunRoutingPolicy(branchedPolicy(), registry, sample, { catalog });
  assert.equal(result.ok, true, JSON.stringify(result.errors));
  assert.equal(result.adapter, "claude");
  assert.equal(result.model, "opus");
  assert.equal(result.qualifiedModel, "claude/opus");
  assert.equal(result.unverified, false);
  assert.deepEqual(result.path.map((step) => step.label), ["IN", "COND", "JEV", "TARGET"]);
  assert.match(result.path[1]!.detail, /high/);
  assert.match(result.path[2]!.detail, /first supported/);
  assert.equal(result.nodes.find((entry) => entry.nodeId === "fallback")!.state, "not-taken");
});

test("a miss takes No match and reaches the fallback model", () => {
  const result = dryRunRoutingPolicy(
    branchedPolicy(),
    registry,
    { ...sample, task: { ...sample.task, risk: "low" } },
    { catalog },
  );
  assert.equal(result.ok, true, JSON.stringify(result.errors));
  assert.equal(result.qualifiedModel, "claude/sonnet");
  assert.deepEqual(result.path.map((step) => step.nodeId), ["in", "cond", "fallback"]);
  assert.equal(result.path[1]!.portLabel, "No match");
});

test("an unavailable live list keeps an eligible model as unverified rather than rejecting it", () => {
  const unavailable = routingCatalogFromEntries([
    { adapter: "claude", status: "unavailable", models: [], detail: "not signed in" },
  ]);
  const policy = branchedPolicy();
  policy.nodes[2] = node("jev", SELECT_JEV, { eligible: ["claude/private-preview"] }, 400, -60);
  const result = dryRunRoutingPolicy(policy, registry, sample, { catalog: unavailable });
  assert.equal(result.ok, true, JSON.stringify(result.errors));
  assert.equal(result.qualifiedModel, "claude/private-preview");
  assert.equal(result.unverified, true);
  assert.ok(result.warnings.some((warning) => warning.code === "model-unverified"));
});

test("validation rejects a port/type mismatch with a readable reason", () => {
  const policy = branchedPolicy();
  policy.edges[2] = { id: "e3", fromNode: "jev", fromPort: "none", toNode: "target", toPort: "in" };
  const report = validate(policy);
  assert.equal(report.ok, false);
  assert.ok(report.errors.some((error) => error.code === "edge-type"));
  assert.ok(report.errors.some((error) => /Cannot connect.*context.*model/s.test(error.message)));
});

test("validation rejects cycles, unreachable rules and a missing fallback", () => {
  const withCycle = branchedPolicy();
  withCycle.nodes.push(node("cond2", CONDITION_MATCH, { attribute: "prompt", operator: "contains", value: "x" }));
  withCycle.edges.push({ id: "e6", fromNode: "cond", fromPort: "match", toNode: "cond2", toPort: "in" });
  withCycle.edges.push({ id: "e7", fromNode: "cond2", fromPort: "match", toNode: "cond2", toPort: "in" });
  assert.ok(validate(withCycle).errors.some((error) => error.code === "cycle"));

  const unreachable = branchedPolicy();
  unreachable.nodes.push(node("orphan", FALLBACK, { model: "claude/sonnet" }));
  assert.ok(validate(unreachable).errors.some((error) => error.code === "unreachable"));

  const noFallback = branchedPolicy();
  noFallback.nodes = noFallback.nodes.filter((entry) => entry.id !== "fallback");
  noFallback.edges = noFallback.edges.filter((edge) => edge.toNode !== "fallback");
  const report = validate(noFallback);
  assert.ok(report.errors.some((error) => error.code === "fallback-missing"));
  assert.ok(report.errors.some((error) => /Fallback/.test(error.message)));
});

test("validation rejects invalid config, unsupported model references and credentials", () => {
  const invalid = branchedPolicy();
  invalid.nodes[1] = node("cond", CONDITION_MATCH, { attribute: "nope", operator: "contains", value: "" });
  invalid.nodes[4] = node("fallback", FALLBACK, { model: "claude/retired", token: "secret" });
  const report = validate(invalid);
  assert.equal(report.ok, false);
  assert.ok(report.errors.some((error) => error.code === "node-config"));
  assert.ok(report.errors.some((error) => error.code === "model-unsupported"));
  assert.ok(report.errors.some((error) => error.code === "secret"));
});

test("validation rejects connecting an output twice and leaving an output unconnected", () => {
  const twice = branchedPolicy();
  twice.nodes.push(node("target2", MODEL_TARGET));
  twice.edges.push({ id: "e6", fromNode: "jev", fromPort: "selected", toNode: "target2", toPort: "in" });
  assert.ok(validate(twice).errors.some((error) => error.code === "output-fanout"));

  const dangling = branchedPolicy();
  dangling.edges = dangling.edges.filter((edge) => edge.fromNode !== "cond" || edge.fromPort !== "no-match");
  assert.ok(validate(dangling).errors.some((error) => error.code === "port-unconnected"));
});

test("modelSupport distinguishes live, unavailable and removed models", () => {
  assert.equal(modelSupport(catalog, "claude", "opus"), "supported");
  assert.equal(modelSupport(catalog, "claude", "retired"), "unsupported");
  assert.equal(modelSupport(catalog, "nope", "opus"), "unknown-harness");
  assert.equal(
    modelSupport(routingCatalogFromEntries([{ adapter: "claude", status: "error", models: [] }]), "claude", "opus"),
    "unverified",
  );
});

test("the project selection round-trips and defaults to automatic", () => {
  assert.deepEqual(projectRoutingSelection({}), AUTOMATIC_ROUTING);
  assert.deepEqual(projectRoutingSelection({ routing: { mode: "policy", policyId: "rpol_1" } }), {
    mode: "policy",
    policyId: "rpol_1",
  });
  const configuration = withProjectRoutingSelection(
    { conventions: "trunk" },
    { mode: "policy", policyId: "rpol_1", accountId: "profile_1" },
  );
  assert.deepEqual(configuration, {
    conventions: "trunk",
    routing: { mode: "policy", policyId: "rpol_1", accountId: "profile_1" },
  });
  assert.deepEqual(withProjectRoutingSelection(configuration, AUTOMATIC_ROUTING), {
    conventions: "trunk",
    routing: { mode: "automatic" },
  });
});
