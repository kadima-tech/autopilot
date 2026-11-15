import {
  AUTOMATIC_ROUTING,
  configRecord,
  dryRunRoutingPolicy,
  modelSupport,
  parseQualifiedModel,
  projectHarnessPolicy,
  projectRoutingSelection,
  routingCatalogFromEntries,
  routingNodeRegistry,
  validateRoutingPolicy,
  withProjectRoutingSelection,
  type RoutingCatalog,
  type RoutingDryRun,
  type RoutingEdge,
  type RoutingNode,
  type RoutingPolicy,
  type RoutingPolicyDefinition,
  type RoutingSelection,
  type RoutingSample,
  type RoutingValidationReport,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "./ids";
import { catalogsFromRuntimes } from "./model-selection";
import { effectiveConfiguration } from "./app-settings";

type Row = Record<string, any>;

const MAX_NODES = 200;
const MAX_EDGES = 400;
const MAX_NAME = 120;
const MAX_DESCRIPTION = 2000;

function record(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function text(value: unknown, limit = 400): string {
  return typeof value === "string" ? value.trim().slice(0, limit) : "";
}

function optionalText(value: unknown, limit = 400): string | null {
  const cleaned = text(value, limit);
  return cleaned || null;
}

function finite(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function json(value: unknown): unknown {
  if (typeof value !== "string") return value;
  try {
    return JSON.parse(value);
  } catch {
    return {};
  }
}

/* ------------------------------------------------------------------ */
/* Node-kind registry and live catalog                                 */
/* ------------------------------------------------------------------ */

/** The node kinds every client reads; adding one means registering it once. */
export function loadRoutingNodeKinds() {
  return routingNodeRegistry.describe();
}

/**
 * The live model catalog, aggregated from every online runtime. This is the
 * same catalog the harness/model picker uses; no second registry exists.
 */
export async function loadRoutingCatalog(db: Db): Promise<RoutingCatalog> {
  const rows = await db.rows<Row>(`select capabilities from runtimes where status = 'online' order by last_seen desc`);
  const entries = catalogsFromRuntimes(rows.map((row) => ({ capabilities: json(row.capabilities) })));
  return routingCatalogFromEntries(
    Array.from(entries.entries()).map(([adapter, catalog]) => ({
      adapter,
      status: catalog.status,
      models: catalog.models.map((model) => ({
        id: model.id,
        label: model.label,
        ...(model.default ? { default: true } : {}),
      })),
      detail: catalog.detail ?? null,
    })),
  );
}

function allowedHarnesses(configuration: unknown): string[] | null {
  return projectHarnessPolicy(configuration).allowedHarnesses;
}

/** The project, with its harness settings resolved against the global defaults. */
async function projectRow(db: Db, projectId: string): Promise<Row | null> {
  const row = await db.one<Row>(`select * from projects where id = $1`, [projectId]);
  return row ? { ...row, configuration: await effectiveConfiguration(db, row.configuration) } : null;
}

export async function routingValidationOptions(db: Db, projectId: string, scopeAccountId: string | null) {
  const project = await projectRow(db, projectId);
  return {
    catalog: await loadRoutingCatalog(db),
    allowedHarnesses: allowedHarnesses(project?.configuration),
    scopeAccountId,
  };
}

/* ------------------------------------------------------------------ */
/* Reading and writing policies                                        */
/* ------------------------------------------------------------------ */

function nodeOf(value: unknown): RoutingNode | null {
  const row = record(value);
  const id = text(row.id, 80);
  const kind = text(row.kind, 80);
  if (!id || !kind) return null;
  const position = record(row.position);
  return {
    id,
    kind,
    label: text(row.label, 120) || kind,
    config: configRecord(row.config),
    position: { x: finite(position.x, 0), y: finite(position.y, 0) },
  };
}

function edgeOf(value: unknown): RoutingEdge | null {
  const row = record(value);
  const id = text(row.id, 80);
  const fromNode = text(row.fromNode, 80);
  const fromPort = text(row.fromPort, 80);
  const toNode = text(row.toNode, 80);
  const toPort = text(row.toPort, 80);
  if (!id || !fromNode || !fromPort || !toNode || !toPort) return null;
  return { id, fromNode, fromPort, toNode, toPort };
}

function definitionOf(row: Row): RoutingPolicyDefinition {
  const stored = record(json(row.definition));
  const nodes = Array.isArray(stored.nodes)
    ? stored.nodes.map(nodeOf).filter((node): node is RoutingNode => node !== null).slice(0, MAX_NODES)
    : [];
  const edges = Array.isArray(stored.edges)
    ? stored.edges.map(edgeOf).filter((edge): edge is RoutingEdge => edge !== null).slice(0, MAX_EDGES)
    : [];
  return {
    name: text(row.name, MAX_NAME) || "Routing policy",
    description: text(row.description, MAX_DESCRIPTION),
    scopeAccountId: optionalText(row.scope_account_id, 80),
    position: finite(row.position, 0),
    nodes,
    edges,
  };
}

export function policyFromRow(row: Row): RoutingPolicy {
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    version: Number(row.version ?? 1),
    ...definitionOf(row),
    createdAt: row.created_at ?? null,
    updatedAt: row.updated_at ?? null,
  };
}

export async function listRoutingPolicies(db: Db, projectId: string): Promise<RoutingPolicy[]> {
  const rows = await db.rows<Row>(
    `select * from routing_policies
      where project_id = $1 and archived_at is null
      order by position asc, created_at asc`,
    [projectId],
  );
  return rows.map(policyFromRow);
}

export async function getRoutingPolicy(db: Db, id: string): Promise<RoutingPolicy | null> {
  const row = await db.one<Row>(
    `select * from routing_policies where id = $1 and archived_at is null`,
    [id],
  );
  return row ? policyFromRow(row) : null;
}

/**
 * Coerce a client-authored policy body. The graph is data; node behaviour is
 * resolved by the registry, so an unknown node kind is caught by validation
 * rather than being trusted here.
 */
export function parsePolicyDraft(value: unknown): RoutingPolicyDefinition {
  const row = record(value);
  const nodes = Array.isArray(row.nodes)
    ? row.nodes.map(nodeOf).filter((node): node is RoutingNode => node !== null).slice(0, MAX_NODES)
    : [];
  const edges = Array.isArray(row.edges)
    ? row.edges.map(edgeOf).filter((edge): edge is RoutingEdge => edge !== null).slice(0, MAX_EDGES)
    : [];
  return {
    name: text(row.name, MAX_NAME),
    description: text(row.description, MAX_DESCRIPTION),
    scopeAccountId: optionalText(row.scopeAccountId ?? row.scope_account_id, 80),
    position: finite(row.position, 0),
    nodes,
    edges,
  };
}

/** A new policy starts as a valid graph, so "New policy" is immediately usable. */
function starterNodes(catalog: RoutingCatalog, allowed: string[] | null): { nodes: RoutingNode[]; edges: RoutingEdge[] } {
  const adapters = Object.values(catalog)
    .filter((entry) => entry.status === "ok" && entry.models.length > 0)
    .filter((entry) => allowed === null || entry.adapter === "scripted" || allowed.includes(entry.adapter));
  const first = adapters[0];
  const fallbackModel = first ? `${first.adapter}/${first.models[0]!.id}` : "";
  const input = {
    id: newId("rnode"),
    kind: "input.context",
    label: "Context / input",
    config: {},
    position: { x: 40, y: 60 },
  } satisfies RoutingNode;
  const fallback = {
    id: newId("rnode"),
    kind: "model.fallback",
    label: "Fallback",
    config: { model: fallbackModel },
    position: { x: 380, y: 60 },
  } satisfies RoutingNode;
  return {
    nodes: [input, fallback],
    edges: [{ id: newId("redge"), fromNode: input.id, fromPort: "next", toNode: fallback.id, toPort: "in" }],
  };
}

export type PolicyWriteResult =
  | { ok: true; policy: RoutingPolicy }
  | { ok: false; error: string; report?: RoutingValidationReport };

function readableErrors(report: RoutingValidationReport): string {
  return report.errors.map((error) => error.message).join(" ");
}

export async function createRoutingPolicy(
  db: Db,
  projectId: string,
  body: unknown,
): Promise<PolicyWriteResult> {
  const project = await projectRow(db, projectId);
  if (!project) return { ok: false, error: "Unknown project." };
  const requested = parsePolicyDraft(body);
  const catalog = await loadRoutingCatalog(db);
  const seed =
    requested.nodes.length > 0
      ? requested
      : {
          ...requested,
          ...starterNodes(catalog, allowedHarnesses(project.configuration)),
        };
  if (!seed.name) seed.name = "Routing policy";
  if (!seed.nodes.length) {
    return {
      ok: false,
      error: "No live model is available to start a routing policy. Refresh a harness and retry.",
    };
  }
  const count = await db.one<Row>(
    `select count(*)::int as n from routing_policies where project_id = $1 and archived_at is null`,
    [projectId],
  );
  if (!body || record(body).position === undefined) seed.position = Number(count?.n ?? 0);
  const report = validateRoutingPolicy(seed, routingNodeRegistry, {
    catalog,
    allowedHarnesses: allowedHarnesses(project.configuration),
    scopeAccountId: seed.scopeAccountId,
  });
  if (!report.ok) return { ok: false, error: readableErrors(report), report };

  const id = newId("rpol");
  await db.rows(
    `insert into routing_policies
       (id, project_id, name, description, scope_account_id, position, version, definition)
     values ($1,$2,$3,$4,$5,$6,1,$7::jsonb)`,
    [
      id,
      projectId,
      seed.name,
      seed.description,
      seed.scopeAccountId,
      Math.trunc(seed.position),
      JSON.stringify(seed),
    ],
  );
  const policy = await getRoutingPolicy(db, id);
  return policy ? { ok: true, policy } : { ok: false, error: "The policy could not be read back." };
}

export async function updateRoutingPolicy(db: Db, id: string, body: unknown): Promise<PolicyWriteResult> {
  const existing = await db.one<Row>(
    `select * from routing_policies where id = $1 and archived_at is null`,
    [id],
  );
  if (!existing) return { ok: false, error: "Unknown routing policy." };
  const project = await projectRow(db, String(existing.project_id));
  if (!project) return { ok: false, error: "Unknown project." };
  const draft = parsePolicyDraft(body);
  if (!draft.name) draft.name = text(existing.name, MAX_NAME) || "Routing policy";
  if (!draft.scopeAccountId) draft.scopeAccountId = optionalText(existing.scope_account_id, 80);
  if (!draft.description) draft.description = text(existing.description, MAX_DESCRIPTION);
  if (record(body).position === undefined) draft.position = finite(existing.position, 0);

  const catalog = await loadRoutingCatalog(db);
  const report = validateRoutingPolicy(draft, routingNodeRegistry, {
    catalog,
    allowedHarnesses: allowedHarnesses(project.configuration),
    scopeAccountId: draft.scopeAccountId,
  });
  if (!report.ok) return { ok: false, error: readableErrors(report), report };

  const version = Number(existing.version ?? 1) + 1;
  await db.rows(
    `update routing_policies
        set name = $2, description = $3, scope_account_id = $4, position = $5,
            version = $6, definition = $7::jsonb, updated_at = now()
      where id = $1`,
    [
      id,
      draft.name,
      draft.description,
      draft.scopeAccountId,
      Math.trunc(draft.position),
      version,
      JSON.stringify(draft),
    ],
  );
  const policy = await getRoutingPolicy(db, id);
  return policy ? { ok: true, policy } : { ok: false, error: "The policy could not be read back." };
}

export async function archiveRoutingPolicy(db: Db, id: string): Promise<{ ok: boolean; error?: string }> {
  const row = await db.one<Row>(
    `select * from routing_policies where id = $1 and archived_at is null`,
    [id],
  );
  if (!row) return { ok: false, error: "Unknown routing policy." };
  const project = await projectRow(db, String(row.project_id));
  const selection = projectRoutingSelection(project?.configuration);
  if (selection.mode === "policy" && selection.policyId === id) {
    return {
      ok: false,
      error: "This policy is the project's selected route. Select automatic routing or another policy first.",
    };
  }
  await db.rows(`update routing_policies set archived_at = now(), updated_at = now() where id = $1`, [id]);
  return { ok: true };
}

/* ------------------------------------------------------------------ */
/* Validation and dry run for a draft                                  */
/* ------------------------------------------------------------------ */

export async function validatePolicyDraft(
  db: Db,
  projectId: string,
  body: unknown,
): Promise<RoutingValidationReport & { policy: RoutingPolicyDefinition }> {
  const project = await projectRow(db, projectId);
  if (!project) {
    return {
      ok: false,
      errors: [{ code: "project", message: "Unknown project." }],
      warnings: [],
      policy: parsePolicyDraft(body),
    };
  }
  const policy = parsePolicyDraft(body);
  const report = validateRoutingPolicy(policy, routingNodeRegistry, {
    catalog: await loadRoutingCatalog(db),
    allowedHarnesses: allowedHarnesses(project.configuration),
    scopeAccountId: policy.scopeAccountId,
  });
  return { ...report, policy };
}

export async function dryRunPolicyDraft(
  db: Db,
  projectId: string,
  body: unknown,
  sample: RoutingSample,
): Promise<RoutingDryRun> {
  const project = await projectRow(db, projectId);
  const policy = parsePolicyDraft(body);
  const persisted = record(body);
  const draft: RoutingPolicy = {
    id: text(persisted.id, 80) || "draft",
    projectId,
    version: Math.max(1, Math.trunc(finite(persisted.version, 1))),
    ...policy,
  };
  if (!project) {
    return dryRunRoutingPolicy(draft, routingNodeRegistry, sample, { catalog: {} });
  }
  return dryRunRoutingPolicy(draft, routingNodeRegistry, sample, {
    catalog: await loadRoutingCatalog(db),
    allowedHarnesses: allowedHarnesses(project.configuration),
    scopeAccountId: policy.scopeAccountId,
  });
}

/* ------------------------------------------------------------------ */
/* Project selection                                                   */
/* ------------------------------------------------------------------ */

export async function loadRoutingSelection(db: Db, projectId: string): Promise<RoutingSelection> {
  const project = await projectRow(db, projectId);
  return project ? projectRoutingSelection(project.configuration) : AUTOMATIC_ROUTING;
}

export async function saveRoutingSelection(
  db: Db,
  projectId: string,
  selection: RoutingSelection,
): Promise<{ ok: true; selection: RoutingSelection } | { ok: false; error: string }> {
  const project = await projectRow(db, projectId);
  if (!project) return { ok: false, error: "Unknown project." };
  const chosen = selection.mode === "policy" ? optionalText(selection.policyId, 80) : null;
  if (selection.mode === "policy" && !chosen) {
    return { ok: false, error: "Choose a policy or select automatic routing." };
  }
  if (chosen) {
    const policy = await getRoutingPolicy(db, chosen);
    if (!policy || policy.projectId !== projectId) {
      return { ok: false, error: "That policy does not belong to this project." };
    }
    const report = validateRoutingPolicy(policy, routingNodeRegistry, {
      catalog: await loadRoutingCatalog(db),
      allowedHarnesses: allowedHarnesses(project.configuration),
      scopeAccountId: policy.scopeAccountId,
    });
    if (!report.ok) {
      return {
        ok: false,
        error: `This policy cannot be selected yet: ${readableErrors(report)}`,
      };
    }
  }
  const next = withProjectRoutingSelection(project.configuration, {
    mode: selection.mode,
    policyId: chosen,
    ...(optionalText(selection.accountId, 80) ? { accountId: optionalText(selection.accountId, 80) } : {}),
  });
  await db.rows(`update projects set configuration = $2::jsonb, updated_at = now() where id = $1`, [
    projectId,
    JSON.stringify(next),
  ]);
  return { ok: true, selection: projectRoutingSelection(next) };
}

/* ------------------------------------------------------------------ */
/* Applying a policy to new work                                       */
/* ------------------------------------------------------------------ */

export interface PolicyRoute {
  adapter: string;
  model: string;
  policyId: string;
  policyName: string;
  policyVersion: number;
  nodePath: string[];
  reasons: string[];
}

/**
 * Resolve a project's selected policy for a *new* work item. Returns `null`
 * when the project uses automatic routing, so the caller keeps the existing
 * harness resolver. Any validation error is returned before a worktree, task
 * or run is created.
 */
export async function resolvePolicyRoute(
  db: Db,
  projectId: string,
  sample: RoutingSample,
): Promise<PolicyRoute | null | { error: string }> {
  const project = await projectRow(db, projectId);
  if (!project) return { error: "Unknown project." };
  const selection = projectRoutingSelection(project.configuration);
  if (selection.mode !== "policy" || !selection.policyId) return null;
  const policy = await getRoutingPolicy(db, selection.policyId);
  if (!policy || policy.projectId !== projectId) {
    return {
      error: "The project's selected routing policy no longer exists. Choose another policy or automatic routing.",
    };
  }
  const result = dryRunRoutingPolicy(policy, routingNodeRegistry, sample, {
    catalog: await loadRoutingCatalog(db),
    allowedHarnesses: allowedHarnesses(project.configuration),
    scopeAccountId: policy.scopeAccountId,
  });
  if (!result.ok || !result.adapter || !result.model) {
    const reasons = result.errors.map((error) => error.message).join(" ");
    return {
      error: `The project's routing policy "${policy.name}" cannot route this task: ${reasons || "no model was resolved."}`,
    };
  }
  if (result.unverified) {
    // Unverified is allowed (absence of a live list is not proof the model was
    // removed), and the existing harness resolver re-checks at run start.
  }
  return {
    adapter: result.adapter,
    model: result.model,
    policyId: policy.id,
    policyName: policy.name,
    policyVersion: policy.version,
    nodePath: result.path.map((step) => step.nodeId),
    reasons: result.path.map((step) => `${step.label}: ${step.detail}`),
  };
}

/** Whether a model reference in a policy is still supported by the live catalog. */
export function policyModelSupport(catalog: RoutingCatalog, qualified: string) {
  const parsed = parseQualifiedModel(qualified);
  if (!parsed) return "unknown-harness" as const;
  return modelSupport(catalog, parsed.adapter, parsed.model);
}
