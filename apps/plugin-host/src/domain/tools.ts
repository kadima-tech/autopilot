import {
  ToolDefinitionInputSchema,
  type EffectiveToolGrant,
  type LeaseToolGrant,
  type ToolParameter,
  type ToolRole,
  type ToolScopeKind,
} from "@autopilot/contracts";
import { BUILTIN_TOOL_SEED } from "@autopilot/contracts/database";
import type { Db } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

/** A plugin's tool as the library and the lease need it. */
export interface PluginToolEntry {
  key: string;
  pluginId: string;
  name: string;
  description: string;
  usage: string;
  permission: string;
  parameters: ToolParameter[];
  roles: ToolRole[];
  /** Whether a project can use the tool now; a lease in a project where it is false does not carry it. */
  available?: (projectId: string) => Promise<boolean>;
}

let pluginTools = new Map<string, PluginToolEntry>();

/** Replace the plugin tools in effect. Called whenever the plugins in effect change. */
export function setPluginTools(tools: PluginToolEntry[]): void {
  pluginTools = new Map(tools.map((tool) => [tool.key, tool]));
}

export function pluginTool(key: string): PluginToolEntry | null {
  return pluginTools.get(key) ?? null;
}

/** What one plugin adds to one agent role's instructions. */
export interface AgentExtensionEntry {
  pluginId: string;
  role: ToolRole;
  instructions: string;
}

/** An agent's instructions are sent with every turn, so what a plugin adds is bounded. */
export const AGENT_INSTRUCTIONS_MAX = 4000;

let agentExtensions: AgentExtensionEntry[] = [];

/** Replace the agent extensions in effect. Called whenever the plugins in effect change. */
export function setAgentExtensions(extensions: AgentExtensionEntry[]): void {
  agentExtensions = extensions;
}

/** What the plugins in effect add to a role's instructions, one entry per extension. */
export function agentInstructions(role: ToolRole): string[] {
  return agentExtensions.filter((extension) => extension.role === role).map((extension) => extension.instructions);
}

export type ToolEndpointMap = Partial<Record<string, string | null | undefined>>;

/**
 * The catalog that existed as hard-coded chat rules before shared management
 * (`packages/contracts/src/database/builtin-tools.json`, which the Rust server
 * seeds from too). Its `version` rises when a built-in tool is added or its
 * role list grows: an existing install re-runs the seed only then.
 * `builtinToolSeed` is pinned to it in tools.test.ts.
 *
 * The seed is additive: it inserts a grant only when that tool/scope has no row
 * at all, so an upgrade never resurrects a revoked grant.
 */
const BUILTIN_TOOLS = BUILTIN_TOOL_SEED.tools;
export const SEED_VERSION = BUILTIN_TOOL_SEED.version;

/** Each built-in tool as `key:role,role`, sorted: what a seed version installs. */
export function builtinToolSeed(): string[] {
  return BUILTIN_TOOLS.map((tool) => `${tool.key}:${[...tool.roles].sort().join(",")}`).sort();
}
const SEED_KEY = "toolCatalogSeedVersion";

function asRecord(value: unknown): Record<string, unknown> {
  if (value && typeof value === "object" && !Array.isArray(value)) return value as Record<string, unknown>;
  if (typeof value === "string") {
    try {
      const parsed = JSON.parse(value);
      return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
    } catch {
      return {};
    }
  }
  return {};
}

function asParameters(value: unknown): ToolParameter[] {
  const parsed = typeof value === "string" ? JSON.parse(value || "[]") : value;
  if (!Array.isArray(parsed)) return [];
  return parsed
    .filter((entry) => entry && typeof entry === "object")
    .map((entry) => {
      const row = entry as Record<string, unknown>;
      return {
        name: String(row.name ?? ""),
        type: ["string", "number", "boolean", "object", "array"].includes(String(row.type))
          ? (String(row.type) as ToolParameter["type"])
          : "string",
        description: String(row.description ?? ""),
        required: Boolean(row.required),
        ...(row.secret === true ? { secret: true } : {}),
      };
    });
}

function parseSeedVersion(value: unknown): number {
  const parsed = typeof value === "string" ? Number(value) : Number(asRecord(value).version ?? value);
  return Number.isFinite(parsed) ? parsed : 0;
}

/**
 * Seed the catalog once, preserving the tool set that existed before the
 * library. A later seed version can add tools; revoked grants are never
 * resurrected because the seed only inserts a grant when that tool/scope has
 * no row at all.
 */
export async function seedToolCatalog(db: Db): Promise<void> {
  const marker = await db.one<Row>(`select value from app_settings where key = $1`, [SEED_KEY]);
  if (parseSeedVersion(marker?.value) >= SEED_VERSION) return;

  await db.tx(async (tx) => {
    for (const tool of BUILTIN_TOOLS) {
      const existing = await tx.one<Row>(`select id from tool_definitions where key = $1`, [tool.key]);
      const id = existing?.id ? String(existing.id) : `tool_${tool.key.replace(/[^a-z0-9]+/g, "_")}`;
      await tx.rows(
        `insert into tool_definitions (id, key, name, description, permission, parameters, handler, current_version, created_by)
         values ($1,$2,$3,$4,$5,$6::jsonb,$7,1,'system:seed')
         on conflict (key) do update set handler = excluded.handler`,
        [id, tool.key, tool.name, tool.description, tool.permission, JSON.stringify(tool.parameters), tool.key],
      );
      await tx.rows(
        `insert into tool_versions (id, tool_id, version, name, description, permission, parameters, created_by)
         values ($1,$2,1,$3,$4,$5,$6::jsonb,'system:seed')
         on conflict (tool_id, version) do nothing`,
        [newId("toolv"), id, tool.name, tool.description, tool.permission, JSON.stringify(tool.parameters)],
      );
      for (const role of tool.roles) {
        await tx.rows(
          `insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by)
           select $1,$2,1,'role',$3,'system:seed'
            where not exists (
              select 1 from tool_grants where tool_id = $2 and scope_kind = 'role' and scope_id = $3
            )`,
          [newId("toolg"), id, role],
        );
      }
    }
    await tx.rows(
      `insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
       on conflict (key) do update set value = excluded.value, updated_at = now()`,
      [SEED_KEY, JSON.stringify(SEED_VERSION)],
    );
  });
}

function definitionIdForKey(key: string): string {
  return `tool_${key.replace(/[^a-z0-9]+/g, "_")}`;
}

export async function loadToolDefinitionByKey(db: Db, key: string): Promise<Row | null> {
  return db.one<Row>(`select * from tool_definitions where key = $1`, [key]);
}

/**
 * The grants that actually apply to an agent.
 *
 * A project grant is more specific than a role grant, so it wins for that tool.
 * A revoked grant is absent; that is what makes revocation take effect on the
 * next resolution without rewriting any worker prompt.
 */
export async function effectiveToolGrants(
  db: Db,
  input: { projectId: string; role: ToolRole },
): Promise<EffectiveToolGrant[]> {
  // Read the version the grant pinned, not the definition's current row: a
  // running worker must resolve the name, permission and parameters it started
  // with even after the library moves on.
  const rows = await db.rows<Row>(
    `select g.*, d.key, v.name, v.description, v.permission, v.secret_ref, d.handler
       from tool_grants g
       join tool_definitions d on d.id = g.tool_id
       join tool_versions v on v.tool_id = g.tool_id and v.version = g.version
      where g.revoked_at is null
        and d.archived_at is null
        and ((g.scope_kind = 'role' and g.scope_id = $1) or (g.scope_kind = 'project' and g.scope_id = $2))
      order by d.key asc`,
    [input.role, input.projectId],
  );
  const byKey = new Map<string, EffectiveToolGrant>();
  for (const row of rows) {
    const key = String(row.key);
    const current = byKey.get(key);
    if (current && current.scopeKind === "project") continue;
    if (current && String(row.scope_kind) !== "project") continue;
    byKey.set(key, {
      toolId: String(row.tool_id),
      key,
      name: String(row.name),
      description: String(row.description ?? ""),
      permission: String(row.permission),
      secretRef: row.secret_ref ? String(row.secret_ref) : null,
      handler: row.handler ? String(row.handler) : null,
      version: Number(row.version),
      scopeKind: row.scope_kind as ToolScopeKind,
      scopeId: String(row.scope_id),
      grantId: String(row.id),
    });
  }
  return [...byKey.values()].sort((a, b) => a.key.localeCompare(b.key));
}

export interface ResolvedToolGrants {
  /** Only tools with a live grant and a runtime endpoint for this run. */
  grants: LeaseToolGrant[];
  /** Every effective grant, including ones this run has no endpoint for. */
  effective: EffectiveToolGrant[];
  /** What plugins add to this role's instructions, for the lease to carry. */
  instructions: string[];
}

/**
 * Resolve the lease tool set. Endpoints are keyed by runtime handler, so a
 * local repository can have a granted `pr.open` without advertising an
 * impossible action.
 */
export async function resolveLeaseToolGrants(
  db: Db,
  input: {
    projectId: string;
    role: ToolRole;
    endpoints: ToolEndpointMap;
    /** The control plane's base URL, for the one endpoint every plugin tool is called through. */
    apiBaseUrl?: string;
  },
): Promise<ResolvedToolGrants> {
  const effective = await effectiveToolGrants(db, input);
  const grants: LeaseToolGrant[] = [];
  for (const grant of effective) {
    if (!grant.handler) continue;
    // A plugin's tool is advertised only while the plugin is in effect: the
    // library row outlives a disabled plugin, the live entry does not.
    const plugin = pluginTools.get(grant.handler);
    if (plugin && input.apiBaseUrl) {
      // A tool that works through a connection the project does not have
      // (Linear in a project without it) would only fail when called.
      if (plugin.available && !(await plugin.available(input.projectId).catch(() => false))) continue;
      grants.push({
        id: grant.key,
        url: `${input.apiBaseUrl}${PLUGIN_TOOL_PATH}/${encodeURIComponent(grant.key)}`,
        version: grant.version,
        usage: plugin.usage,
      });
      continue;
    }
    const url = input.endpoints[grant.handler];
    if (!url) continue;
    grants.push({ id: grant.key, url, version: grant.version });
  }
  return { grants, effective, instructions: agentInstructions(input.role) };
}

/**
 * Keep the grants a chat surface may carry. The surface's spec lists the
 * control plane's own endpoints it allows; a plugin tool is not on that list
 * by name (plugins are added at runtime), so it rides along whenever its grant
 * for the role resolved to the plugin endpoint.
 */
export function grantsForSurface(resolved: ResolvedToolGrants, surfaceTools: readonly string[]): ResolvedToolGrants {
  const allowed = new Set(surfaceTools);
  return {
    ...resolved,
    grants: resolved.grants.filter((grant) => allowed.has(grant.id) || pluginTools.has(grant.id)),
  };
}

/** The route a harness asks whether it may run a tool call (a shell command, a fetch); every lease that runs a harness carries it. */
export const TOOL_APPROVAL_PATH = "/api/agent/tools/approval";

/** The route every plugin tool is called through, followed by the tool's key. */
export const PLUGIN_TOOL_PATH = "/api/agent/tools/call";

/**
 * Put the plugin tools in effect into the library, so they can be granted,
 * revoked and versioned like any other tool. A tool is added once with the
 * role grants its plugin asks for; after that the library row is the
 * operator's, so a revoked grant stays revoked and an edited description
 * stays edited.
 */
export async function registerPluginTools(db: Db, tools: PluginToolEntry[]): Promise<void> {
  for (const tool of tools) {
    const parsed = ToolDefinitionInputSchema.safeParse({
      key: tool.key,
      name: tool.name,
      description: tool.description,
      permission: tool.permission,
      parameters: tool.parameters,
    });
    if (!parsed.success) {
      throw new Error(`Tool "${tool.key}": ${parsed.error.issues[0]?.message ?? "invalid definition"}`);
    }
    const value = parsed.data;
    const existing = await loadToolDefinitionByKey(db, tool.key);
    if (existing) {
      if (String(existing.handler ?? "") !== tool.key) {
        await db.rows(`update tool_definitions set handler = $2 where id = $1`, [existing.id, tool.key]);
      }
      // A role the plugin asks for that has never had a grant row (a role new
      // since the tool was added) is granted; a revoked grant keeps its row,
      // so it stays revoked.
      for (const role of tool.roles) {
        await db.rows(
          `insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by)
           select $1,$2,1,'role',$3,$4
            where not exists (select 1 from tool_grants where tool_id = $2 and scope_kind = 'role' and scope_id = $3)`,
          [newId("toolg"), existing.id, role, `plugin:${tool.pluginId}`],
        );
      }
      continue;
    }
    const id = definitionIdForKey(tool.key);
    const author = `plugin:${tool.pluginId}`;
    await db.tx(async (tx) => {
      await tx.rows(
        `insert into tool_definitions (id, key, name, description, permission, parameters, handler, current_version, created_by)
         values ($1,$2,$3,$4,$5,$6::jsonb,$7,1,$8)`,
        [id, value.key, value.name, value.description, value.permission, JSON.stringify(value.parameters), tool.key, author],
      );
      await tx.rows(
        `insert into tool_versions (id, tool_id, version, name, description, permission, parameters, created_by)
         values ($1,$2,1,$3,$4,$5,$6::jsonb,$7)`,
        [newId("toolv"), id, value.name, value.description, value.permission, JSON.stringify(value.parameters), author],
      );
      for (const role of tool.roles) {
        await tx.rows(
          `insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by)
           values ($1,$2,1,'role',$3,$4)`,
          [newId("toolg"), id, role, author],
        );
      }
    });
  }
}

/**
 * Snapshot the resolved set on the lease. This is the version pin: a later
 * definition edit or grant update does not change what this lease advertises.
 */
export async function pinLeaseTools(
  db: Db,
  leaseId: string,
  resolved: ResolvedToolGrants,
): Promise<void> {
  for (const grant of resolved.effective) {
    if (!grant.handler || !resolved.grants.some((entry) => entry.id === grant.key)) continue;
    const version = await db.one<Row>(
      `select * from tool_versions where tool_id = $1 and version = $2`,
      [grant.toolId, grant.version],
    );
    if (!version) continue;
    await db.rows(
      `insert into tool_leases (lease_id, tool_key, tool_id, version, scope_kind, scope_id, definition)
       values ($1,$2,$3,$4,$5,$6,$7::jsonb)
       on conflict (lease_id, tool_key) do nothing`,
      [
        leaseId,
        grant.key,
        grant.toolId,
        grant.version,
        grant.scopeKind,
        grant.scopeId,
        JSON.stringify({
          name: version.name,
          description: version.description,
          permission: version.permission,
          parameters: asParameters(version.parameters),
          secretRef: version.secret_ref ? String(version.secret_ref) : null,
        }),
      ],
    );
  }
}

export interface ToolAccessResult {
  ok: boolean;
  error?: string;
  /** The definition version this lease may use, even after a library update. */
  version?: number;
}

/**
 * Live access check for a tool call.
 *
 * Revocation is intentionally checked against current grants, not the lease
 * snapshot: revoking access must stop the next call on a running worker. The
 * version still comes from the pin, so a definition change cannot alter a
 * worker mid-run.
 */
export async function checkToolAccess(
  db: Db,
  input: { leaseId: string; projectId: string; role: ToolRole; toolKey: string },
): Promise<ToolAccessResult> {
  const pinned = await db.one<Row>(
    `select version from tool_leases where lease_id = $1 and tool_key = $2`,
    [input.leaseId, input.toolKey],
  );
  if (!pinned) return { ok: false, error: "This tool was not granted to this run." };
  const effective = await effectiveToolGrants(db, { projectId: input.projectId, role: input.role });
  const live = effective.find((grant) => grant.key === input.toolKey);
  if (!live) return { ok: false, error: "This tool's access has been revoked." };
  return { ok: true, version: Number(pinned.version) };
}

/** True when a lease predates the shared library and has no pinned tool rows. */
export async function leaseHasPinnedTools(db: Db, leaseId: string): Promise<boolean> {
  const row = await db.one<Row>(`select count(*)::int as n from tool_leases where lease_id = $1`, [leaseId]);
  return Number(row?.n ?? 0) > 0;
}
