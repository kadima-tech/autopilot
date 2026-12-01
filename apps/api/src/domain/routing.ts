import {
  configRecord,
  dryRunRoutingPolicy,
  projectHarnessPolicy,
  projectRoutingSelection,
  routingCatalogFromEntries,
  routingNodeRegistry,
  type RoutingCatalog,
  type RoutingEdge,
  type RoutingNode,
  type RoutingPolicy,
  type RoutingPolicyDefinition,
  type RoutingSample,
} from "@autopilot/contracts";
import type { Db } from "../db";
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

/**
 * The live model catalog, aggregated from every online runtime. This is the
 * same catalog the harness/model picker uses; no second registry exists.
 */
async function loadRoutingCatalog(db: Db): Promise<RoutingCatalog> {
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

/* ------------------------------------------------------------------ */
/* Reading policies                                                    */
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

function policyFromRow(row: Row): RoutingPolicy {
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    version: Number(row.version ?? 1),
    ...definitionOf(row),
    createdAt: row.created_at ?? null,
    updatedAt: row.updated_at ?? null,
  };
}

async function getRoutingPolicy(db: Db, id: string): Promise<RoutingPolicy | null> {
  const row = await db.one<Row>(
    `select * from routing_policies where id = $1 and archived_at is null`,
    [id],
  );
  return row ? policyFromRow(row) : null;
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
