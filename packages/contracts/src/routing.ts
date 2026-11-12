/**
 * Model-routing policy: node kinds, typed ports, graph validation and the
 * deterministic dry-run evaluator.
 *
 * This module is the one description of what a routing policy *means*. The
 * control plane validates and evaluates with it, and the native canvas, the
 * ordered form and the dry-run strip all read the same node-kind descriptors
 * and post the same draft to the same endpoints. There is deliberately no
 * second graph model in the UI.
 *
 * A node kind is a stable identity plus typed labelled ports, a declared
 * config schema and its own behaviour. `RoutingNodeRegistry` accepts new kinds
 * without a change to the graph, policy or evaluation code below; the bundled
 * kinds are just the first callers of `register`.
 *
 * Routing only chooses a model. A kind returns one of its declared outputs; it
 * never runs code, calls a tool or performs a side effect.
 */

/* ------------------------------------------------------------------ */
/* Ports, config schema and node kinds                                 */
/* ------------------------------------------------------------------ */

export type RoutingPortType = "context" | "model";
export type RoutingNodeCategory = "input" | "condition" | "selector" | "target";

export interface RoutingPort {
  id: string;
  label: string;
  type: RoutingPortType;
}

export interface RoutingConfigOption {
  value: string;
  label: string;
}

export type RoutingConfigField = {
  key: string;
  label: string;
  help?: string;
  required?: boolean;
} & (
  | { kind: "text" | "textarea" | "number" | "checkbox"; placeholder?: string }
  | { kind: "select" | "multi-select"; options: RoutingConfigOption[] }
  | { kind: "models" | "harnesses"; multiple?: boolean }
  | { kind: "attributes" }
);

/** One model reference in a node config, for live-catalog validation. */
export interface RoutingModelRef {
  field: string;
  value: string;
}

export interface RoutingValueContext {
  type: "context";
  context: RoutingSample;
}

export interface RoutingValueModel {
  type: "model";
  adapter: string;
  model: string;
  label: string;
  /** The live list did not settle support; the choice is kept and labelled. */
  unverified?: boolean;
}

export type RoutingValue = RoutingValueContext | RoutingValueModel;

export interface RoutingNodeResult {
  /** Outputs the node chose. A routing kind chooses exactly one. */
  outputs: Array<{ port: string; value: RoutingValue; detail: string }>;
  /** Set by a terminal kind: the model this path resolves to. */
  terminal?: RoutingValueModel;
}

export interface RoutingNodeEvaluatorInput {
  config: Record<string, unknown>;
  value: RoutingValue;
  catalog: RoutingCatalog;
}

export interface RoutingNodeKind {
  /** Stable identity, e.g. `condition.match`. Never reuse an id. */
  id: string;
  label: string;
  description: string;
  category: RoutingNodeCategory;
  /** The one entry point of a policy. Exactly one start kind is expected. */
  start?: boolean;
  /** A terminal kind resolves a model and has no outputs. */
  terminal?: boolean;
  inputs: RoutingPort[];
  outputs: RoutingPort[];
  config: RoutingConfigField[];
  /** Readable config problems; the engine blocks save/apply on any of them. */
  validateConfig(config: Record<string, unknown>): string[];
  /** Model references this config names, checked against the live catalog. */
  modelRefs?(config: Record<string, unknown>): RoutingModelRef[];
  evaluate(input: RoutingNodeEvaluatorInput): RoutingNodeResult;
}

/** What the canvas, form and inspector receive; no functions cross the wire. */
export interface RoutingNodeKindDescriptor {
  id: string;
  label: string;
  description: string;
  category: RoutingNodeCategory;
  start: boolean;
  terminal: boolean;
  inputs: RoutingPort[];
  outputs: RoutingPort[];
  config: RoutingConfigField[];
}

const KIND_ID = /^[a-z][a-z0-9]*(\.[a-z][a-z0-9-]*)+$/;
const PORT_ID = /^[a-z][a-z0-9-]*$/;

/**
 * The one place node kinds are registered.
 *
 * Registration validates the identity and ports up front, so a malformed kind
 * fails at startup rather than producing an unroutable graph later.
 */
export class RoutingNodeRegistry {
  private readonly kinds = new Map<string, RoutingNodeKind>();

  register(kind: RoutingNodeKind): void {
    if (!KIND_ID.test(kind.id)) {
      throw new Error(`Node kind "${kind.id}" must look like "group.name" (lowercase, dot-separated).`);
    }
    if (this.kinds.has(kind.id)) {
      throw new Error(`Node kind "${kind.id}" is already registered.`);
    }
    if (!kind.label.trim()) throw new Error(`Node kind "${kind.id}" needs a label.`);
    if (!kind.description.trim()) throw new Error(`Node kind "${kind.id}" needs a description.`);
    if (kind.terminal && kind.outputs.length > 0) {
      throw new Error(`Node kind "${kind.id}" is terminal but declares outputs.`);
    }
    if (!kind.terminal && kind.outputs.length === 0) {
      throw new Error(`Node kind "${kind.id}" must declare an output or be terminal.`);
    }
    if (kind.start && kind.inputs.length > 0) {
      throw new Error(`Node kind "${kind.id}" starts a policy but declares inputs.`);
    }
    const seen = new Set<string>();
    for (const port of [...kind.inputs, ...kind.outputs]) {
      if (!PORT_ID.test(port.id)) {
        throw new Error(`Node kind "${kind.id}" has an invalid port id "${port.id}".`);
      }
      if (!port.label.trim()) throw new Error(`Port "${port.id}" on "${kind.id}" needs a label.`);
      if (port.type !== "context" && port.type !== "model") {
        throw new Error(`Port "${port.id}" on "${kind.id}" has an unknown type.`);
      }
      if (seen.has(port.id)) {
        throw new Error(`Node kind "${kind.id}" declares port "${port.id}" more than once.`);
      }
      seen.add(port.id);
    }
    this.kinds.set(kind.id, kind);
  }

  get(id: string): RoutingNodeKind | undefined {
    return this.kinds.get(id);
  }

  all(): RoutingNodeKind[] {
    return Array.from(this.kinds.values());
  }

  describe(): RoutingNodeKindDescriptor[] {
    return this.all().map((kind) => ({
      id: kind.id,
      label: kind.label,
      description: kind.description,
      category: kind.category,
      start: kind.start === true,
      terminal: kind.terminal === true,
      inputs: kind.inputs,
      outputs: kind.outputs,
      config: kind.config,
    }));
  }
}

/* ------------------------------------------------------------------ */
/* Config helpers                                                      */
/* ------------------------------------------------------------------ */

export function configRecord(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function configString(config: Record<string, unknown>, key: string): string {
  const value = config[key];
  return typeof value === "string" ? value.trim() : "";
}

function configStringList(config: Record<string, unknown>, key: string): string[] {
  const value = config[key];
  const raw =
    typeof value === "string"
      ? value.split(",")
      : Array.isArray(value)
        ? value.filter((entry): entry is string => typeof entry === "string")
        : [];
  return Array.from(new Set(raw.map((entry) => entry.trim()).filter(Boolean)));
}

export interface RoutingAttribute {
  key: string;
  value: string;
}

export function configAttributes(config: Record<string, unknown>): RoutingAttribute[] {
  const value = config.attributes;
  if (Array.isArray(value)) {
    return value
      .map((entry) => configRecord(entry))
      .map((entry) => ({ key: configString(entry, "key"), value: configString(entry, "value") }))
      .filter((entry) => entry.key);
  }
  const record = configRecord(value);
  return Object.entries(record)
    .filter(([key]) => key.trim())
    .map(([key, value]) => ({ key: key.trim(), value: typeof value === "string" ? value.trim() : String(value) }));
}

const ATTRIBUTES: RoutingConfigOption[] = [
  { value: "prompt", label: "Prompt" },
  { value: "task.title", label: "Task title" },
  { value: "task.objective", label: "Task objective" },
  { value: "task.risk", label: "Task risk" },
  { value: "task.project", label: "Project id" },
  { value: "task.tags", label: "Task tags" },
  { value: "attribute", label: "Input attribute" },
];

const OPERATORS: RoutingConfigOption[] = [
  { value: "contains", label: "contains" },
  { value: "equals", label: "equals" },
  { value: "startsWith", label: "starts with" },
  { value: "notContains", label: "does not contain" },
];

const RISKS: RoutingConfigOption[] = [
  { value: "low", label: "Low" },
  { value: "medium", label: "Medium" },
  { value: "high", label: "High" },
  { value: "critical", label: "Critical" },
];

const SECRET_KEY = /(secret|token|password|api[_-]?key|credential|authorization|bearer)/i;

function secretKeys(config: Record<string, unknown>): string[] {
  return Object.keys(config).filter((key) => SECRET_KEY.test(key));
}

function noSecrets(config: Record<string, unknown>, kind: string): string[] {
  return secretKeys(config).map(
    (key) =>
      `Node ${kind} may not store "${key}". Jev credentials come from the existing secret store, never from the graph.`,
  );
}

/* ------------------------------------------------------------------ */
/* Bundled kinds                                                       */
/* ------------------------------------------------------------------ */

export const INPUT_CONTEXT = "input.context";
export const CONDITION_MATCH = "condition.match";
export const CONDITION_RISK = "condition.risk";
export const SELECT_JEV = "select.jev";
export const MODEL_TARGET = "model.target";
export const FALLBACK = "model.fallback";

/** The entry point: prompt and task attributes flow into the policy. */
function inputContextKind(): RoutingNodeKind {
  return {
    id: INPUT_CONTEXT,
    label: "Context / input",
    description: "The prompt and task attributes every rule is evaluated against.",
    category: "input",
    start: true,
    inputs: [],
    outputs: [{ id: "next", label: "Context", type: "context" }],
    config: [
      {
        key: "prompt",
        label: "Routing prompt",
        kind: "textarea",
        placeholder: "Optional extra routing guidance. The dry run uses its own sample prompt.",
        help: "Stored with the policy only. It does not start work or call a model.",
      },
      {
        key: "attributes",
        label: "Default attributes",
        kind: "attributes",
        help: "key=value pairs available to a condition's Input attribute.",
      },
    ],
    validateConfig(config) {
      const errors = noSecrets(config, INPUT_CONTEXT);
      if (configString(config, "prompt").length > 4000) {
        errors.push("Routing prompt must be 4000 characters or fewer.");
      }
      return errors;
    },
    evaluate(input) {
      if (input.value.type !== "context") {
        return { outputs: [], terminal: undefined };
      }
      const defaults: Record<string, string> = {};
      for (const attribute of configAttributes(input.config)) defaults[attribute.key] = attribute.value;
      return {
        outputs: [
          {
            port: "next",
            value: {
              type: "context",
              context: {
                ...input.value.context,
                attributes: { ...defaults, ...(input.value.context.attributes ?? {}) },
              },
            },
            detail: "Loaded the prompt and task attributes.",
          },
        ],
      };
    },
  };
}

function matchText(actual: string, operator: string, expected: string): boolean {
  const haystack = actual.toLocaleLowerCase();
  const needle = expected.toLocaleLowerCase();
  switch (operator) {
    case "equals":
      return haystack === needle;
    case "startsWith":
      return haystack.startsWith(needle);
    case "notContains":
      return !haystack.includes(needle);
    case "contains":
    default:
      return haystack.includes(needle);
  }
}

function attributeValue(context: RoutingSample, attribute: string, key: string): string {
  switch (attribute) {
    case "prompt":
      return context.prompt;
    case "task.title":
      return context.task.title;
    case "task.objective":
      return context.task.objective;
    case "task.risk":
      return context.task.risk;
    case "task.project":
      return context.task.projectId ?? "";
    case "task.tags":
      return (context.task.tags ?? []).join(", ");
    case "attribute":
      return context.attributes?.[key] ?? "";
    default:
      return "";
  }
}

/** A deterministic condition with exactly the two labelled outputs asked for. */
function conditionMatchKind(): RoutingNodeKind {
  return {
    id: CONDITION_MATCH,
    label: "Condition",
    description: "Compare one task attribute. Match and No match are separate outputs.",
    category: "condition",
    inputs: [{ id: "in", label: "Context", type: "context" }],
    outputs: [
      { id: "match", label: "Match", type: "context" },
      { id: "no-match", label: "No match", type: "context" },
    ],
    config: [
      { key: "attribute", label: "Attribute", kind: "select", options: ATTRIBUTES, required: true },
      {
        key: "key",
        label: "Attribute key",
        kind: "text",
        placeholder: "complexity",
        help: "Only used when Attribute is Input attribute.",
      },
      { key: "operator", label: "Operator", kind: "select", options: OPERATORS, required: true },
      { key: "value", label: "Value", kind: "text", placeholder: "refactor", required: true },
    ],
    validateConfig(config) {
      const errors = noSecrets(config, CONDITION_MATCH);
      if (!ATTRIBUTES.some((option) => option.value === configString(config, "attribute"))) {
        errors.push("Choose a supported condition attribute.");
      }
      if (!OPERATORS.some((option) => option.value === configString(config, "operator"))) {
        errors.push("Choose a supported condition operator.");
      }
      if (!configString(config, "value")) errors.push("A condition needs a value to compare against.");
      if (configString(config, "attribute") === "attribute" && !configString(config, "key")) {
        errors.push("An Input attribute condition needs an attribute key.");
      }
      return errors;
    },
    evaluate(input) {
      if (input.value.type !== "context") return { outputs: [] };
      const field = configString(input.config, "attribute");
      const operator = configString(input.config, "operator");
      const expected = configString(input.config, "value");
      const key = configString(input.config, "key");
      const actual = attributeValue(input.value.context, field, key);
      const matched = matchText(actual, operator, expected);
      const label = ATTRIBUTES.find((option) => option.value === field)?.label ?? field;
      return {
        outputs: [
          {
            port: matched ? "match" : "no-match",
            value: input.value,
            detail: matched
              ? `${label} ${OPERATORS.find((option) => option.value === operator)?.label ?? operator} "${expected}".`
              : `${label} does not ${OPERATORS.find((option) => option.value === operator)?.label ?? operator} "${expected}".`,
          },
        ],
      };
    },
  };
}

/**
 * The extra v1 kind. It is added by calling `register` like any other kind;
 * nothing in the graph, policy or dry-run engine knows it by name.
 */
function conditionRiskKind(): RoutingNodeKind {
  return {
    id: CONDITION_RISK,
    label: "Risk gate",
    description: "Take Match when the task's risk is one of the selected levels.",
    category: "condition",
    inputs: [{ id: "in", label: "Context", type: "context" }],
    outputs: [
      { id: "match", label: "Match", type: "context" },
      { id: "no-match", label: "No match", type: "context" },
    ],
    config: [
      {
        key: "risks",
        label: "Risks",
        kind: "multi-select",
        options: RISKS,
        required: true,
        help: "At least one risk level.",
      },
    ],
    validateConfig(config) {
      const errors = noSecrets(config, CONDITION_RISK);
      const risks = configStringList(config, "risks");
      if (risks.length === 0) errors.push("Choose at least one risk level.");
      if (risks.some((risk) => !RISKS.some((option) => option.value === risk))) {
        errors.push("The risk gate contains an unsupported risk level.");
      }
      return errors;
    },
    evaluate(input) {
      if (input.value.type !== "context") return { outputs: [] };
      const selected = configStringList(input.config, "risks");
      const risk = input.value.context.task.risk;
      const matched = selected.includes(risk);
      return {
        outputs: [
          {
            port: matched ? "match" : "no-match",
            value: input.value,
            detail: matched
              ? `Risk "${risk}" is in ${selected.join(", ")}.`
              : `Risk "${risk}" is not in ${selected.join(", ")}.`,
          },
        ],
      };
    },
  };
}

export function parseQualifiedModel(value: string): { adapter: string; model: string } | null {
  const raw = value.trim();
  const slash = raw.indexOf("/");
  if (slash <= 0 || slash === raw.length - 1) return null;
  const adapter = raw.slice(0, slash).trim();
  const model = raw.slice(slash + 1).trim();
  if (!adapter || !model) return null;
  return { adapter, model };
}

/**
 * The Jev decision slot.
 *
 * Jev is a separate planned service (ptask_e1c457a5c8), so v1 fills the slot
 * deterministically: it walks the configured eligible models in order and
 * picks the first the live catalog still reports. The node never carries a
 * credential; when the classifier is wired it resolves its secret through the
 * existing harness secret store, not through this config.
 */
function selectJevKind(): RoutingNodeKind {
  return {
    id: SELECT_JEV,
    label: "Jev selector",
    description:
      "Jev picks a model from the eligible list and the live catalog. No credential is stored in the policy.",
    category: "selector",
    inputs: [{ id: "in", label: "Context", type: "context" }],
    outputs: [
      { id: "selected", label: "Selected", type: "model" },
      { id: "none", label: "No eligible model", type: "context" },
    ],
    config: [
      {
        key: "eligible",
        label: "Eligible models",
        kind: "models",
        multiple: true,
        required: true,
        help: "In priority order. A model the live catalog no longer reports blocks save.",
      },
    ],
    validateConfig(config) {
      const errors = noSecrets(config, SELECT_JEV);
      const eligible = configStringList(config, "eligible");
      if (eligible.length === 0) errors.push("A Jev selector needs at least one eligible model.");
      for (const value of eligible) {
        if (!parseQualifiedModel(value)) {
          errors.push(`"${value}" must name a model as harness/model.`);
        }
      }
      return errors;
    },
    modelRefs(config) {
      return configStringList(config, "eligible").map((value) => ({ field: "eligible", value }));
    },
    evaluate(input) {
      if (input.value.type !== "context") return { outputs: [] };
      const eligible = configStringList(input.config, "eligible");
      let fallback: RoutingValueModel | null = null;
      for (const value of eligible) {
        const parsed = parseQualifiedModel(value);
        if (!parsed) continue;
        const support = modelSupport(input.catalog, parsed.adapter, parsed.model);
        const label = modelLabel(input.catalog, parsed.adapter, parsed.model) ?? parsed.model;
        const candidate: RoutingValueModel = {
          type: "model",
          adapter: parsed.adapter,
          model: parsed.model,
          label,
          ...(support === "unverified" ? { unverified: true } : {}),
        };
        if (support === "supported") {
          return {
            outputs: [
              {
                port: "selected",
                value: candidate,
                detail: `Jev slot selected ${parsed.adapter}/${parsed.model} from the eligible list (first supported by the live catalog).`,
              },
            ],
          };
        }
        if (support === "unverified" && !fallback) fallback = candidate;
      }
      if (fallback) {
        return {
          outputs: [
            {
              port: "selected",
              value: fallback,
              detail: `Selected ${fallback.adapter}/${fallback.model}; the live catalog could not confirm it, so it is unverified.`,
            },
          ],
        };
      }
      return {
        outputs: [
          {
            port: "none",
            value: input.value,
            detail: "No eligible model is reported by the live catalog.",
          },
        ],
      };
    },
  };
}

/** The terminal that consumes the selector's model value. */
function modelTargetKind(): RoutingNodeKind {
  return {
    id: MODEL_TARGET,
    label: "Model target",
    description: "Resolves the policy to the model chosen upstream. It has no side effects.",
    category: "target",
    terminal: true,
    inputs: [{ id: "in", label: "Model", type: "model" }],
    outputs: [],
    config: [],
    validateConfig(config) {
      return noSecrets(config, MODEL_TARGET);
    },
    evaluate(input) {
      if (input.value.type !== "model") return { outputs: [] };
      return {
        outputs: [],
        terminal: input.value,
      };
    },
  };
}

/** The required safety net: a model when no other rule produced one. */
function fallbackKind(): RoutingNodeKind {
  return {
    id: FALLBACK,
    label: "Fallback",
    description: "A model the policy can always fall back to. Every policy needs one.",
    category: "target",
    terminal: true,
    inputs: [{ id: "in", label: "Context", type: "context" }],
    outputs: [],
    config: [
      {
        key: "model",
        label: "Fallback model",
        kind: "models",
        required: true,
        help: "Must be in the live catalog.",
      },
    ],
    validateConfig(config) {
      const errors = noSecrets(config, FALLBACK);
      const value = configString(config, "model");
      if (!value) errors.push("A fallback needs a model.");
      else if (!parseQualifiedModel(value)) errors.push(`"${value}" must name a model as harness/model.`);
      return errors;
    },
    modelRefs(config) {
      const value = configString(config, "model");
      return value ? [{ field: "model", value }] : [];
    },
    evaluate(input) {
      if (input.value.type !== "context") return { outputs: [] };
      const parsed = parseQualifiedModel(configString(input.config, "model"));
      if (!parsed) return { outputs: [] };
      const support = modelSupport(input.catalog, parsed.adapter, parsed.model);
      return {
        outputs: [],
        terminal: {
          type: "model",
          adapter: parsed.adapter,
          model: parsed.model,
          label: modelLabel(input.catalog, parsed.adapter, parsed.model) ?? parsed.model,
          ...(support === "unverified" ? { unverified: true } : {}),
        },
      };
    },
  };
}

/** Register every v1 kind. A new kind is one more `register` call. */
export function registerBuiltInRoutingNodes(registry: RoutingNodeRegistry): RoutingNodeRegistry {
  registry.register(inputContextKind());
  registry.register(conditionMatchKind());
  registry.register(conditionRiskKind());
  registry.register(selectJevKind());
  registry.register(modelTargetKind());
  registry.register(fallbackKind());
  return registry;
}

export function createRoutingRegistry(): RoutingNodeRegistry {
  return registerBuiltInRoutingNodes(new RoutingNodeRegistry());
}

/** The registry the control plane serves to every client. */
export const routingNodeRegistry = createRoutingRegistry();

export function describeRoutingNodeKinds(registry: RoutingNodeRegistry = routingNodeRegistry): RoutingNodeKindDescriptor[] {
  return registry.describe();
}

/* ------------------------------------------------------------------ */
/* Policy and graph                                                    */
/* ------------------------------------------------------------------ */

export interface RoutingPosition {
  x: number;
  y: number;
}

export interface RoutingNode {
  id: string;
  kind: string;
  label: string;
  config: Record<string, unknown>;
  position: RoutingPosition;
}

export interface RoutingEdge {
  id: string;
  fromNode: string;
  fromPort: string;
  toNode: string;
  toPort: string;
}

export interface RoutingPolicyDefinition {
  name: string;
  description: string;
  /** Optional harness account (profile id) this policy is scoped to. */
  scopeAccountId: string | null;
  /** Display/selection order within the project. */
  position: number;
  nodes: RoutingNode[];
  edges: RoutingEdge[];
}

export interface RoutingPolicy extends RoutingPolicyDefinition {
  id: string;
  projectId: string;
  version: number;
  createdAt?: string | null;
  updatedAt?: string | null;
}

export interface RoutingSample {
  prompt: string;
  task: {
    title: string;
    objective: string;
    risk: string;
    projectId?: string;
    tags?: string[];
  };
  attributes?: Record<string, string>;
}

export interface RoutingTaskContext {
  title: string;
  objective: string;
  risk: string;
  projectId?: string;
  tags?: string[];
}

export function routingSampleFromTask(prompt: string, task: RoutingTaskContext): RoutingSample {
  return { prompt, task };
}

/* ------------------------------------------------------------------ */
/* Catalog                                                             */
/* ------------------------------------------------------------------ */

export interface RoutingCatalogModel {
  id: string;
  label?: string;
  default?: boolean;
}

export interface RoutingCatalogEntry {
  adapter: string;
  status: "ok" | "unavailable" | "error";
  models: RoutingCatalogModel[];
  detail?: string | null;
}

export type RoutingCatalog = Record<string, RoutingCatalogEntry>;

export type RoutingModelSupport = "supported" | "unverified" | "unsupported" | "unknown-harness";

export function modelSupport(catalog: RoutingCatalog, adapter: string, model: string): RoutingModelSupport {
  const entry = catalog[adapter];
  if (!entry) return "unknown-harness";
  if (entry.status !== "ok" || entry.models.length === 0) return "unverified";
  return entry.models.some((candidate) => candidate.id === model) ? "supported" : "unsupported";
}

export function modelLabel(catalog: RoutingCatalog, adapter: string, model: string): string | null {
  const entry = catalog[adapter];
  const found = entry?.models.find((candidate) => candidate.id === model);
  return found ? found.label ?? found.id : null;
}

export function routingCatalogFromEntries(entries: RoutingCatalogEntry[]): RoutingCatalog {
  const catalog: RoutingCatalog = {};
  for (const entry of entries) {
    if (!entry.adapter.trim()) continue;
    catalog[entry.adapter.trim()] = { ...entry, adapter: entry.adapter.trim() };
  }
  return catalog;
}

/* ------------------------------------------------------------------ */
/* Validation                                                          */
/* ------------------------------------------------------------------ */

export interface RoutingIssue {
  code: string;
  message: string;
  nodeId?: string;
  edgeId?: string;
}

export interface RoutingValidationReport {
  ok: boolean;
  errors: RoutingIssue[];
  warnings: RoutingIssue[];
}

export interface RoutingValidationOptions {
  catalog: RoutingCatalog;
  /** The project's harness assignment; null means it has not narrowed the fleet. */
  allowedHarnesses?: string[] | null;
  /** Harness account (profile id) the policy is scoped to, if any. */
  scopeAccountId?: string | null;
}

function issue(code: string, message: string, extra: Omit<RoutingIssue, "code" | "message"> = {}): RoutingIssue {
  return { code, message, ...extra };
}

function finite(value: unknown): boolean {
  return typeof value === "number" && Number.isFinite(value);
}

export function validateRoutingPolicy(
  policy: RoutingPolicyDefinition,
  registry: RoutingNodeRegistry,
  options: RoutingValidationOptions,
): RoutingValidationReport {
  const errors: RoutingIssue[] = [];
  const warnings: RoutingIssue[] = [];
  const catalog = options.catalog;
  const allowed = options.allowedHarnesses ?? null;

  if (!policy.name.trim()) errors.push(issue("name", "A policy needs a name."));
  if (policy.name.trim().length > 120) errors.push(issue("name", "A policy name must be 120 characters or fewer."));
  if (policy.description.length > 2000) errors.push(issue("description", "A policy description must be 2000 characters or fewer."));
  if (policy.nodes.length === 0) errors.push(issue("empty", "A policy needs at least an input node."));
  if (!finite(policy.position)) errors.push(issue("position", "The policy order must be a number."));

  const nodes = new Map<string, RoutingNode>();
  for (const node of policy.nodes) {
    if (!node.id.trim()) {
      errors.push(issue("node-id", "Every node needs an id."));
      continue;
    }
    if (nodes.has(node.id)) {
      errors.push(issue("node-duplicate", `Node id "${node.id}" appears more than once.`, { nodeId: node.id }));
      continue;
    }
    nodes.set(node.id, node);
    if (!node.label.trim()) errors.push(issue("node-label", `Node "${node.id}" needs a label.`, { nodeId: node.id }));
    const kind = registry.get(node.kind);
    if (!kind) {
      errors.push(issue("node-kind", `Node "${node.id}" uses unknown node kind "${node.kind}".`, { nodeId: node.id }));
      continue;
    }
    for (const message of kind.validateConfig(configRecord(node.config))) {
      errors.push(issue("node-config", `${node.label || kind.label}: ${message}`, { nodeId: node.id }));
    }
    if (!finite(node.position?.x) || !finite(node.position?.y)) {
      errors.push(issue("node-position", `Node "${node.label || node.id}" has an invalid position.`, { nodeId: node.id }));
    }
    if (kind.terminal && policy.edges.some((edge) => edge.fromNode === node.id)) {
      errors.push(issue("terminal-edge", `${node.label || kind.label} is a final model choice and cannot have outgoing connections.`, { nodeId: node.id }));
    }
    if (!kind.terminal) {
      for (const port of kind.outputs) {
        if (!policy.edges.some((edge) => edge.fromNode === node.id && edge.fromPort === port.id)) {
          errors.push(issue("port-unconnected", `${node.label || kind.label}'s "${port.label}" output is not connected, so a rule can stop without a model.`, { nodeId: node.id }));
        }
      }
    }
    if (kind.modelRefs) {
      for (const ref of kind.modelRefs(configRecord(node.config))) {
        const parsed = parseQualifiedModel(ref.value);
        if (!parsed) continue; // The config validator already said this.
        if (allowed !== null && parsed.adapter !== "scripted" && !allowed.includes(parsed.adapter)) {
          errors.push(issue("model-not-allowed", `${node.label || kind.label} names ${parsed.adapter}, which this project has not assigned.`, { nodeId: node.id }));
          continue;
        }
        const support = modelSupport(catalog, parsed.adapter, parsed.model);
        if (support === "unknown-harness") {
          errors.push(issue("model-unknown-harness", `${parsed.adapter} is not in the live model catalog. Refresh the harness and retry.`, { nodeId: node.id }));
        } else if (support === "unsupported") {
          const alternatives = catalog[parsed.adapter]?.models.map((model) => model.id).join(", ") ?? "";
          errors.push(issue("model-unsupported", `${parsed.adapter} does not currently report "${parsed.model}".${alternatives ? ` Available: ${alternatives}.` : ""}`, { nodeId: node.id }));
        } else if (support === "unverified") {
          warnings.push(issue("model-unverified", `${parsed.adapter} has no usable live list right now, so ${parsed.model} is unverified.`, { nodeId: node.id }));
        }
      }
    }
  }

  const edgeIds = new Set<string>();
  for (const edge of policy.edges) {
    if (!edge.id.trim()) errors.push(issue("edge-id", "Every connection needs an id."));
    if (edgeIds.has(edge.id)) errors.push(issue("edge-duplicate", `Connection id "${edge.id}" appears more than once.`, { edgeId: edge.id }));
    edgeIds.add(edge.id);
    const from = nodes.get(edge.fromNode);
    const to = nodes.get(edge.toNode);
    if (!from) {
      errors.push(issue("edge-node", `Connection "${edge.id}" starts at node "${edge.fromNode}", which does not exist.`, { edgeId: edge.id }));
      continue;
    }
    if (!to) {
      errors.push(issue("edge-node", `Connection "${edge.id}" ends at node "${edge.toNode}", which does not exist.`, { edgeId: edge.id }));
      continue;
    }
    const fromKind = registry.get(from.kind);
    const toKind = registry.get(to.kind);
    if (!fromKind || !toKind) continue;
    const output = fromKind.outputs.find((port) => port.id === edge.fromPort);
    const input = toKind.inputs.find((port) => port.id === edge.toPort);
    if (!output) {
      errors.push(issue("edge-port", `Connection "${edge.id}" leaves "${from.label || from.kind}" through an unknown port "${edge.fromPort}".`, { edgeId: edge.id }));
      continue;
    }
    if (!input) {
      errors.push(issue("edge-port", `Connection "${edge.id}" enters "${to.label || to.kind}" through an unknown port "${edge.toPort}".`, { edgeId: edge.id }));
      continue;
    }
    if (output.type !== input.type) {
      errors.push(issue(
        "edge-type",
        `Cannot connect ${from.label || fromKind.label}'s "${output.label}" (${output.type}) to ${to.label || toKind.label}'s "${input.label}" (${input.type}).`,
        { edgeId: edge.id },
      ));
    }
    if (policy.edges.filter((other) => other.fromNode === edge.fromNode && other.fromPort === edge.fromPort).length > 1) {
      errors.push(issue("output-fanout", `${from.label || fromKind.label}'s "${output.label}" output can only have one connection.`, { edgeId: edge.id }));
    }
  }

  const starts = policy.nodes.filter((node) => registry.get(node.kind)?.start === true);
  if (starts.length === 0) errors.push(issue("start-missing", "A policy needs one Context / input node to start from."));
  if (starts.length > 1) errors.push(issue("start-multiple", "A policy can only have one Context / input node."));

  // Reachability and cycles are defined over the graph, independent of which
  // branch a sample happens to take.
  const adjacency = new Map<string, string[]>();
  for (const node of policy.nodes) adjacency.set(node.id, []);
  for (const edge of policy.edges) {
    if (nodes.has(edge.fromNode) && nodes.has(edge.toNode)) adjacency.get(edge.fromNode)!.push(edge.toNode);
  }
  if (starts.length === 1) {
    const seen = new Set<string>();
    const queue = [starts[0]!.id];
    while (queue.length) {
      const id = queue.shift()!;
      if (seen.has(id)) continue;
      seen.add(id);
      queue.push(...(adjacency.get(id) ?? []));
    }
    for (const node of policy.nodes) {
      if (!seen.has(node.id)) {
        errors.push(issue("unreachable", `${node.label || node.id} is unreachable from Context / input.`, { nodeId: node.id }));
      }
    }
  }

  // Colors: 0 unvisited, 1 on stack, 2 done.
  const color = new Map<string, number>();
  let cycle: string[] | null = null;
  const visit = (id: string, stack: string[]): void => {
    if (cycle) return;
    const state = color.get(id) ?? 0;
    if (state === 1) {
      const at = stack.indexOf(id);
      cycle = [...stack.slice(at >= 0 ? at : 0), id];
      return;
    }
    if (state === 2) return;
    color.set(id, 1);
    stack.push(id);
    for (const next of adjacency.get(id) ?? []) visit(next, stack);
    stack.pop();
    color.set(id, 2);
  };
  for (const node of policy.nodes) visit(node.id, []);
  if (cycle) {
    const labels = (cycle as string[]).map((id) => nodes.get(id)?.label || id).join(" → ");
    errors.push(issue("cycle", `The policy contains a cycle: ${labels}.`));
  }

  const fallbacks = policy.nodes.filter((node) => node.kind === FALLBACK);
  if (fallbacks.length === 0) {
    errors.push(issue("fallback-missing", "A policy needs a Fallback node so it can always choose a model."));
  }
  if (fallbacks.length > 1) {
    warnings.push(issue("fallback-multiple", "More than one Fallback is configured; the dry run shows which one a path reaches."));
  }

  const secretNodes = policy.nodes.filter((node) =>
    Object.keys(configRecord(node.config)).some((key) => SECRET_KEY.test(key)),
  );
  if (secretNodes.length > 0) {
    errors.push(issue("secret", "A node config may not contain credentials. Jev credentials come from the existing secret store."));
  }

  return { ok: errors.length === 0, errors, warnings };
}

/* ------------------------------------------------------------------ */
/* Dry run                                                             */
/* ------------------------------------------------------------------ */

export interface RoutingEvaluationStep {
  nodeId: string;
  kind: string;
  label: string;
  /** The output the node chose, or `null` for a terminal kind. */
  port: string | null;
  portLabel: string | null;
  detail: string;
}

export interface RoutingNodeState {
  nodeId: string;
  label: string;
  state: "taken" | "not-taken";
  detail: string;
}

export interface RoutingDryRun {
  ok: boolean;
  policyId: string;
  policyName: string;
  policyVersion: number;
  adapter: string | null;
  model: string | null;
  qualifiedModel: string | null;
  modelLabel: string | null;
  unverified: boolean;
  path: RoutingEvaluationStep[];
  nodes: RoutingNodeState[];
  errors: RoutingIssue[];
  warnings: RoutingIssue[];
}

export function dryRunRoutingPolicy(
  policy: RoutingPolicy,
  registry: RoutingNodeRegistry,
  sample: RoutingSample,
  options: RoutingValidationOptions,
): RoutingDryRun {
  const validation = validateRoutingPolicy(policy, registry, options);
  const base: RoutingDryRun = {
    ok: false,
    policyId: policy.id,
    policyName: policy.name,
    policyVersion: policy.version,
    adapter: null,
    model: null,
    qualifiedModel: null,
    modelLabel: null,
    unverified: false,
    path: [],
    nodes: policy.nodes.map((node) => ({
      nodeId: node.id,
      label: node.label || node.kind,
      state: "not-taken",
      detail: "Not on the path the sample took.",
    })),
    errors: validation.errors,
    warnings: validation.warnings,
  };
  if (!validation.ok) return base;

  const start = policy.nodes.find((node) => registry.get(node.kind)?.start === true);
  if (!start) return base;
  const nodes = new Map(policy.nodes.map((node) => [node.id, node]));
  const edges = policy.edges;
  const path: RoutingEvaluationStep[] = [];
  const taken = new Set<string>();
  let current: RoutingNode | undefined = start;
  let value: RoutingValue = { type: "context", context: sample };
  let terminal: RoutingValueModel | null = null;
  const limit = policy.nodes.length + 1;

  for (let step = 0; current && step < limit; step += 1) {
    const kind = registry.get(current.kind);
    if (!kind) break;
    taken.add(current.id);
    const result = kind.evaluate({ config: configRecord(current.config), value, catalog: options.catalog });
    if (result.terminal) {
      terminal = result.terminal;
      path.push({
        nodeId: current.id,
        kind: current.kind,
        label: current.label || kind.label,
        port: null,
        portLabel: null,
        detail: `Resolved to ${result.terminal.adapter}/${result.terminal.model}.`,
      });
      break;
    }
    const output = result.outputs[0];
    if (!output) {
      path.push({
        nodeId: current.id,
        kind: current.kind,
        label: current.label || kind.label,
        port: null,
        portLabel: null,
        detail: "The node produced no output, so the policy cannot continue.",
      });
      break;
    }
    const port = kind.outputs.find((candidate) => candidate.id === output.port);
    path.push({
      nodeId: current.id,
      kind: current.kind,
      label: current.label || kind.label,
      port: output.port,
      portLabel: port?.label ?? output.port,
      detail: output.detail,
    });
    value = output.value;
    const edge = edges.find((candidate) => candidate.fromNode === current!.id && candidate.fromPort === output.port);
    if (!edge) {
      path.push({
        nodeId: current.id,
        kind: current.kind,
        label: current.label || kind.label,
        port: output.port,
        portLabel: port?.label ?? output.port,
        detail: "This output is not connected, so the path stops here.",
      });
      break;
    }
    current = nodes.get(edge.toNode);
  }

  const nodesState = base.nodes.map((node) =>
    taken.has(node.nodeId)
      ? { ...node, state: "taken" as const, detail: "Evaluated for this sample." }
      : node,
  );

  if (!terminal) {
    return {
      ...base,
      path,
      nodes: nodesState,
      errors: [...validation.errors, issue("no-model", "The path did not reach a model target or fallback.")],
    };
  }

  return {
    ...base,
    ok: true,
    adapter: terminal.adapter,
    model: terminal.model,
    qualifiedModel: `${terminal.adapter}/${terminal.model}`,
    modelLabel: terminal.label,
    unverified: terminal.unverified === true,
    path,
    nodes: nodesState,
    errors: [],
  };
}

/* ------------------------------------------------------------------ */
/* Project selection                                                   */
/* ------------------------------------------------------------------ */

export type RoutingSelectionMode = "automatic" | "policy";

export interface RoutingSelection {
  mode: RoutingSelectionMode;
  policyId: string | null;
  /** Optional harness account (profile id) the policy is scoped to. */
  accountId?: string | null;
}

export const AUTOMATIC_ROUTING: RoutingSelection = { mode: "automatic", policyId: null };

function record(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/** Read `project.configuration.routing`, tolerating older/hand-edited shapes. */
export function projectRoutingSelection(configuration: unknown): RoutingSelection {
  const config = record(configuration);
  const raw = record(config.routing);
  const mode = raw.mode === "policy" ? "policy" : "automatic";
  const policyId = typeof raw.policyId === "string" && raw.policyId.trim() ? raw.policyId.trim() : null;
  const accountId = typeof raw.accountId === "string" && raw.accountId.trim() ? raw.accountId.trim() : null;
  return mode === "policy" && policyId
    ? { mode, policyId, ...(accountId ? { accountId } : {}) }
    : { mode: "automatic", policyId: null, ...(accountId ? { accountId } : {}) };
}

/** Return a new configuration with the selection written canonically. */
export function withProjectRoutingSelection(
  configuration: unknown,
  selection: RoutingSelection,
): Record<string, unknown> {
  const config = { ...record(configuration) };
  if (selection.mode === "policy" && selection.policyId) {
    config.routing = {
      mode: "policy",
      policyId: selection.policyId,
      ...(selection.accountId ? { accountId: selection.accountId } : {}),
    };
  } else {
    config.routing = { mode: "automatic" };
  }
  return config;
}
