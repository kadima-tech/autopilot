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

export interface RoutingAttribute {
  key: string;
  value: string;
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

export function modelLabel(catalog: RoutingCatalog, adapter: string, model: string): string | null {
  const entry = catalog[adapter];
  const found = entry?.models.find((candidate) => candidate.id === model);
  return found ? found.label ?? found.id : null;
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
