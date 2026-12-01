import {
  CORE_TOOL_HANDLERS,
  TOOL_ENV_SECRET_NAMES,
  TOOL_INTEGRATION_SECRET_FIELDS,
  TOOL_ROLE_LABELS,
  ToolDefinitionInputSchema,
  isToolSecretRef,
  parseToolSecretRef,
  type EffectiveToolGrant,
  type LeaseToolGrant,
  type ToolDefinitionInput,
  type ToolDefinitionUpdate,
  type ToolDefinitionView,
  type ToolGrantInput,
  type ToolGrantView,
  type ToolParameter,
  type ToolRole,
  type ToolScopeKind,
  type ToolSecretRefView,
  type ToolVersionView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

/**
 * Runtime handlers the library can map a definition onto.
 *
 * A definition whose key has a handler becomes available to a worker whose
 * lease has an endpoint for it. The control plane's own tools are
 * `CORE_TOOL_HANDLERS` (in the contracts, so the Rust server reads the same
 * list); a plugin's tools join while the plugin is in effect. A definition
 * without a handler is still a first-class library entry (it can be
 * versioned, granted and revoked); it is simply not advertised.
 */
const CORE_HANDLERS: ReadonlySet<string> = new Set(CORE_TOOL_HANDLERS);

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

interface BuildinTool {
  key: string;
  name: string;
  description: string;
  permission: string;
  parameters: ToolParameter[];
  roles: ToolRole[];
}

const param = (
  name: string,
  type: ToolParameter["type"],
  description: string,
  required = false,
): ToolParameter => ({ name, type, description, required });

/**
 * The catalog that existed as hard-coded chat rules before shared management.
 *
 * Seeding these definitions and role grants preserves the tool set every
 * surface already had. From then on the library is the source of truth: a
 * revoked grant is not re-added on the next boot.
 */
const BUILTIN_TOOLS: BuildinTool[] = [
  {
    key: "pr.open",
    name: "Open pull request",
    description:
      "Provide the title and description for the pull request the platform opens when this run finishes.",
    permission: "change_request:write",
    parameters: [
      param("title", "string", "Concise pull request title.", true),
      param("body", "string", "What changed and why."),
      param("draft", "boolean", "Open as a draft pull request."),
    ],
    roles: ["engineering"],
  },
  {
    key: "image.add",
    name: "Publish image",
    description: "Publish a screenshot or image produced by this run to the activity and completed task.",
    permission: "run:write",
    parameters: [
      param("name", "string", "File name, e.g. checkout-after.png."),
      param("mimeType", "string", "image/png, image/jpeg, image/gif, image/webp, or image/avif."),
      param("data", "string", "Base64 payload, optionally as a data URL.", true),
      param("caption", "string", "What this image shows, e.g. 'after' or 'mobile checkout'."),
    ],
    roles: ["engineering"],
  },
  {
    key: "planning.context",
    name: "Read project context",
    description: "Read the live project snapshot, board, notes and pending actions.",
    permission: "planning:read",
    parameters: [],
    roles: ["pm", "breakout"],
  },
  {
    key: "planning.focus",
    name: "Focus planning panel",
    description: "Point the planning workspace at a ticket, note or workstream.",
    permission: "planning:interact",
    parameters: [param("target", "object", "The panel target to focus.")],
    roles: ["pm", "breakout"],
  },
  {
    key: "planning.action",
    name: "Propose planning action",
    description: "Propose a board, ticket or note action for the human to approve.",
    permission: "planning:write",
    parameters: [param("action", "object", "The action proposal.")],
    roles: ["pm", "breakout"],
  },
  {
    key: "planning.plan",
    name: "Write project plan",
    description: "Write or replace the project's shared plan.",
    permission: "planning:write",
    parameters: [param("body", "string", "The plan body.")],
    roles: ["pm"],
  },
  {
    key: "planning.refine",
    name: "Refine rough note",
    description: "Turn a rough note into a structured ticket proposal.",
    permission: "planning:write",
    parameters: [param("noteId", "string", "The rough note to refine.")],
    roles: ["pm", "breakout"],
  },
  {
    key: "planning.note",
    name: "Capture or read project note",
    description:
      "Capture a rough note in the project without creating a ticket, or read one note in full with operation \"read\" and its noteId (the planning context carries only an excerpt).",
    permission: "note:write",
    parameters: [
      param("operation", "string", "create (default) or read."),
      param("noteId", "string", "The note to read in full when operation is read."),param("title", "string", "Short note title."), param("body", "string", "Note body.", true)],
    roles: ["pm", "breakout"],
  },
  {
    key: "planning.config",
    name: "Request configuration",
    description:
      "Ask the user for one named credential or configuration value in the conversation. The value is entered in a protected reply, written to the existing credential store and never returned to the agent.",
    permission: "planning:write",
    parameters: [
      param("requestKey", "string", "Stable storage key for this value.", true),
      param("name", "string", "What the value is called.", true),
      param("purpose", "string", "What the value is for and what it unblocks."),
      param("destination", "string", "Where the platform will use it."),
      param("scope", "string", "project, or account when the user deliberately shares it."),
      param("secret", "boolean", "Mask the input. True for keys and tokens."),
      param("required", "boolean", "True when work is blocked until it is set."),
    ],
    roles: ["pm"],
  },
  {
    key: "planning.memory",
    name: "Search or write project memory",
    description:
      "Search the project's durable memory (local keyword index, no model tokens), or, from the PM thread only, assess a session and write the durable claims it settled.",
    permission: "memory:write",
    parameters: [
      param("operation", "string", "search, or assess (PM only).", true),
      param("query", "string", "Words to search for."),
      param("summary", "string", "For assess: what this session settled."),
      param("learnings", "array", "For assess: one tight, durable claim per learning."),
    ],
    roles: ["pm", "breakout"],
  },
  {
    key: "planning.initiative",
    name: "Keep an initiative's account",
    description:
      "Create and update the project's initiatives: one outcome with its tickets, follow-ups, checks, watched metrics, flags and cleanup items. A phase or item is only completed with linked evidence the control plane verifies (a completed run, a merged PR, passing CI, a worker's completed report or a Done ticket); an unsupported done claim is refused. Ticket status is never written. Only a person signs off.",
    permission: "planning:write",
    parameters: [
      param("operation", "string", "create, update, add_item, update_item, remove_item, complete, reopen.", true),
      param("initiativeId", "string", "The initiative to change (from context.initiatives)."),
      param("itemId", "string", "The item to change, complete or reopen."),
      param("phase", "string", "implementation, verification, observation or cleanup, to complete or reopen a phase."),
      param("evidence", "array", "For complete: [{kind: run|pr|check|brief|ticket, ref, note}]."),
    ],
    roles: ["pm"],
  },
  {
    key: "planning.ask",
    name: "Ask a worker a question",
    description:
      "Ask one of the project's workstreams a question in an agent-to-agent thread, apart from the PM conversation. The worker answers from its work so far without changing anything, and its reply comes back to the PM's next turn. The PM conversation shows one line that they communicated; the user can open the thread. It never gives work, approves a permission or starts anything the project's rules do not allow.",
    permission: "planning:write",
    parameters: [
      param("requestKey", "string", "A stable key; a retry with it returns the same question.", true),
      param("workstreamId", "string", "The workstream to ask (from context.workstreams).", true),
      param("question", "string", "One question the worker can answer from its work.", true),
    ],
    roles: ["pm"],
  },
  {
    key: "memory.propose",
    name: "Propose project learning",
    description:
      "Surface one reusable project learning for the PM to assess. It is a candidate, never a durable memory write.",
    permission: "memory:propose",
    parameters: [
      param("statement", "string", "One concise, reusable project claim.", true),
      param("evidence", "string", "What showed this to be true."),
      param("tags", "array", "Optional retrieval tags."),
    ],
    roles: ["engineering"],
  },
  {
    key: "discovery.record",
    name: "Record discovery",
    description:
      "Record what discovery found on the ticket: what was inspected and what could not be, the risks and the recommendation (proceed, split, options when approaches differ materially, or blocked on missing access). The agent never splits a ticket, decides a split or chooses among options itself.",
    permission: "ticket:discover",
    parameters: [
      param("recommendation", "string", "proceed, split or blocked.", true),
      param("summary", "string", "What was found."),
      param("inspected", "array", "What was inspected."),
      param("couldNotInspect", "array", "What could not be inspected."),
      param("risks", "array", "The risks found."),
      param("missingAccess", "string", "For blocked: exactly what access is missing."),
      param("packages", "array", "For split: at least two {title, risk} work packages."),
    ],
    roles: ["engineering"],
  },
  {
    key: "playbook.record",
    name: "Record a playbook entry",
    description:
      "Record how to run, build, test or screenshot the project in its playbook, so every later run starts with it. The entry is marked as recorded by this run until the user changes it. The project's rules cannot be recorded this way.",
    permission: "project:playbook",
    parameters: [
      param("field", "string", "toolchains, run, runFake, runReal, build, test or capture.", true),
      param("command", "string", "The command, run without a shell in the checkout. A capture command contains {out}.", true),
      param("note", "string", "Caveats, such as what a capture does not show."),
    ],
    roles: ["engineering"],
  },  {
    key: "repo.switch",
    name: "Switch repository",
    description:
      "Move the ticket to another repository of the same project when this run's checkout is the wrong one. The run stops, its workstream is closed without a pull request, and the ticket starts again in the chosen repository.",
    permission: "workstream:repository",
    parameters: [
      param("repo", "string", "The project repository to move to, by name or id.", true),
      param("reason", "string", "Why this checkout is the wrong one."),
    ],
    roles: ["engineering"],
  },
  {
    key: "investigate",
    name: "Investigate a computer or an app on it",
    description:
      "Look where the user's problem happens: list the computers and approved targets, propose a target (a computer, or an app on it with its logs, data folder, process and port) for the user to approve once, then read files and logs, run commands and watch a log while the user reproduces the issue. Runs through the worker on that computer, outside any checkout, under the user's permission rules: reads inside the target never ask, other commands ask unless a rule allows them, and deny rules always win.",
    permission: "computer:investigate",
    parameters: [
      param("operation", "string", "targets, request, status, read, run, watch, output or stop.", true),
      param("target", "string", "The target's name or id."),
      param("computer", "string", "The computer's runtime id or name."),
      param("command", "string", "For run or watch: the shell command."),
      param("path", "string", "For read or watch: the file, folder or local URL."),
      param("scope", "string", "For request: what you want to investigate and why."),
    ],
    roles: ["engineering"],
  },
  {
    key: "desktop",
    name: "Drive a virtual desktop",
    description:
      "Start a throwaway virtual desktop on the run's computer (the project picks a Linux container, a Linux micro virtual machine or a macOS virtual machine), open the app under test in it, take screenshots, click, type and run commands there, so the agent tests GUI and macOS apps without touching the user's own screen, input or apps. Offered only in projects that turned the virtual desktop on; the worker deletes the desktop when the run ends.",
    permission: "computer:virtual-desktop",
    parameters: [
      param("operation", "string", "start, status, screenshot, click, type, key, exec, open or stop.", true),
      param("x", "number", "For click: the x coordinate in the screenshot's pixels."),
      param("y", "number", "For click: the y coordinate in the screenshot's pixels."),
      param("text", "string", "For type: the text to type."),
      param("key", "string", "For key: a key with optional modifiers, such as cmd+q, ctrl+q or return."),
      param("command", "string", "For exec: the shell command to run inside the desktop."),
      param("path", "string", "For open: the app or executable to open, as a path in the run's checkout."),
    ],
    roles: ["engineering"],
  },
  {
    key: "workstream.status",
    name: "Read this work's state",
    description:
      "Read the workstream's state as the platform recorded it: whether its commits are on the forge or only on one computer, the pull request and whether it can merge, CI, how the previous run ended and what waits on the user. The same state the app shows.",
    permission: "workstream:read",
    parameters: [],
    roles: ["engineering"],
  },
];

/**
 * Bump when a built-in tool is added or its role list grows: an existing
 * install re-runs the seed only when this rises. `builtinToolSeed` is pinned to
 * it in tools.test.ts, so a change without a bump fails there.
 *
 * The seed is additive: it inserts a grant only when that tool/scope has no row
 * at all. A revoked grant keeps its row, so an upgrade never resurrects it; a
 * grant that was never seeded has no row, so an upgrade can add it.
 */
export const SEED_VERSION = 13;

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

function grantLabel(row: Row, projects: Map<string, string>): string {
  if (String(row.scope_kind) === "role") {
    return TOOL_ROLE_LABELS[String(row.scope_id) as ToolRole] ?? String(row.scope_id);
  }
  return projects.get(String(row.scope_id)) ?? String(row.scope_id);
}

function mapGrant(row: Row, projects: Map<string, string>): ToolGrantView {
  return {
    id: String(row.id),
    toolId: String(row.tool_id),
    toolKey: String(row.key ?? ""),
    version: Number(row.version),
    scopeKind: row.scope_kind as ToolScopeKind,
    scopeId: String(row.scope_id),
    scopeLabel: grantLabel(row, projects),
    grantedAt: toIso(row.created_at) ?? new Date(0).toISOString(),
    revokedAt: toIso(row.revoked_at),
  };
}

function mapVersion(row: Row): ToolVersionView {
  return {
    version: Number(row.version),
    name: String(row.name),
    description: String(row.description ?? ""),
    permission: String(row.permission),
    parameters: asParameters(row.parameters),
    secretRef: row.secret_ref ? String(row.secret_ref) : null,
    createdAt: toIso(row.created_at) ?? new Date(0).toISOString(),
  };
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

/**
 * A definition may name a secret, never contain one. Parameters are a call
 * contract (names, types, descriptions); values live in the secret store.
 */
function validateSecretShape(input: { secretRef?: string | null; parameters: ToolParameter[] }): void {
  if (input.secretRef && !isToolSecretRef(input.secretRef)) {
    throw new Error("Secret references must use env:NAME or integration:provider:field.");
  }
  if (input.parameters.some((entry) => entry.secret) && !input.secretRef) {
    throw new Error("A parameter marked secret needs a secret reference.");
  }
}

export async function loadToolDefinitionRow(db: Db, id: string): Promise<Row | null> {
  return db.one<Row>(`select * from tool_definitions where id = $1`, [id]);
}

export async function loadToolDefinitionByKey(db: Db, key: string): Promise<Row | null> {
  return db.one<Row>(`select * from tool_definitions where key = $1`, [key]);
}

/** One view with all versions and grants; the caller supplies redacted secret availability. */
export async function mapToolDefinitionView(
  db: Db,
  row: Row,
  options: { projectId?: string | null; projects?: Map<string, string> } = {},
): Promise<ToolDefinitionView> {
  const [versionRows, grantRows] = await Promise.all([
    db.rows<Row>(`select * from tool_versions where tool_id = $1 order by version desc`, [row.id]),
    db.rows<Row>(
      `select g.*, d.key from tool_grants g join tool_definitions d on d.id = g.tool_id
        where g.tool_id = $1 order by g.created_at asc`,
      [row.id],
    ),
  ]);
  const projects = options.projects ?? (await projectNames(db));
  const secretRef = row.secret_ref ? String(row.secret_ref) : null;
  return {
    id: String(row.id),
    key: String(row.key),
    name: String(row.name),
    description: String(row.description ?? ""),
    permission: String(row.permission),
    parameters: asParameters(row.parameters),
    secretRef,
    currentVersion: Number(row.current_version),
    executable: runtimeHandlerFor(String(row.key)) !== null,
    createdAt: toIso(row.created_at) ?? new Date(0).toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date(0).toISOString(),
    versions: versionRows.map(mapVersion),
    grants: grantRows.map((grant) => mapGrant(grant, projects)),
    secretAvailable: secretRef
      ? (await resolveToolSecret(db, options.projectId ?? null, secretRef)).available
      : false,
  };
}

export async function projectNames(db: Db): Promise<Map<string, string>> {
  const rows = await db.rows<Row>(`select id, name from projects`);
  return new Map(rows.map((row) => [String(row.id), String(row.name)]));
}

export async function listToolDefinitions(
  db: Db,
  options: { projectId?: string | null } = {},
): Promise<ToolDefinitionView[]> {
  const rows = await db.rows<Row>(`select * from tool_definitions where archived_at is null order by name asc, key asc`);
  const projects = await projectNames(db);
  return Promise.all(
    rows.map((row) => mapToolDefinitionView(db, row, { projectId: options.projectId, projects })),
  );
}

export async function createToolDefinition(
  db: Db,
  input: ToolDefinitionInput,
): Promise<ToolDefinitionView> {
  const parsed = ToolDefinitionInputSchema.safeParse(input);
  if (!parsed.success) throw new Error(parsed.error.issues[0]?.message ?? "Invalid tool definition");
  const value = parsed.data;
  validateSecretShape(value);
  if (await loadToolDefinitionByKey(db, value.key)) {
    throw new Error(`A tool with the key "${value.key}" already exists.`);
  }
  const id = definitionIdForKey(value.key);
  await db.tx(async (tx) => {
    await tx.rows(
      `insert into tool_definitions (id, key, name, description, permission, parameters, secret_ref, handler, current_version)
       values ($1,$2,$3,$4,$5,$6::jsonb,$7,$8,1)`,
      [
        id,
        value.key,
        value.name,
        value.description,
        value.permission,
        JSON.stringify(value.parameters),
        value.secretRef ?? null,
        runtimeHandlerFor(value.key),
      ],
    );
    await tx.rows(
      `insert into tool_versions (id, tool_id, version, name, description, permission, parameters, secret_ref)
       values ($1,$2,1,$3,$4,$5,$6::jsonb,$7)`,
      [
        newId("toolv"),
        id,
        value.name,
        value.description,
        value.permission,
        JSON.stringify(value.parameters),
        value.secretRef ?? null,
      ],
    );
  });
  const row = await loadToolDefinitionRow(db, id);
  if (!row) throw new Error("The tool was saved but could not be read back.");
  return mapToolDefinitionView(db, row);
}

export interface UpdateToolResult {
  tool: ToolDefinitionView;
  previousVersion: number;
  currentVersion: number;
  /** Live grants still pinned to an older version. */
  affectedGrants: number;
}

/**
 * Append a version. Existing grants keep the version they were pinned to, so a
 * running worker is not silently changed; callers can explicitly move a grant
 * to the new version.
 */
export async function updateToolDefinition(
  db: Db,
  id: string,
  patch: ToolDefinitionUpdate,
): Promise<UpdateToolResult> {
  const existing = await loadToolDefinitionRow(db, id);
  if (!existing) throw new Error("Unknown tool definition.");
  if (patch.key !== undefined && patch.key !== existing.key) {
    throw new Error("A tool key cannot change once the tool exists; create a new tool instead.");
  }
  const merged = {
    key: String(existing.key),
    name: patch.name ?? String(existing.name),
    description: patch.description ?? String(existing.description ?? ""),
    permission: patch.permission ?? String(existing.permission),
    parameters: patch.parameters ?? asParameters(existing.parameters),
    secretRef: patch.secretRef !== undefined ? patch.secretRef : existing.secret_ref ? String(existing.secret_ref) : null,
  };
  const parsed = ToolDefinitionInputSchema.safeParse(merged);
  if (!parsed.success) throw new Error(parsed.error.issues[0]?.message ?? "Invalid tool definition");
  const value = parsed.data;
  validateSecretShape({ secretRef: value.secretRef ?? null, parameters: value.parameters ?? [] });
  const changed =
    value.name !== existing.name ||
    (value.description ?? "") !== String(existing.description ?? "") ||
    value.permission !== existing.permission ||
    JSON.stringify(value.parameters ?? []) !== JSON.stringify(asParameters(existing.parameters)) ||
    (value.secretRef ?? null) !== (existing.secret_ref ? String(existing.secret_ref) : null);
  if (!changed) throw new Error("No changes to save.");
  const previousVersion = Number(existing.current_version);
  const currentVersion = previousVersion + 1;
  await db.tx(async (tx) => {
    await tx.rows(
      `insert into tool_versions (id, tool_id, version, name, description, permission, parameters, secret_ref)
       values ($1,$2,$3,$4,$5,$6,$7::jsonb,$8)`,
      [
        newId("toolv"),
        id,
        currentVersion,
        value.name,
        value.description ?? "",
        value.permission,
        JSON.stringify(value.parameters ?? []),
        value.secretRef ?? null,
      ],
    );
    await tx.rows(
      `update tool_definitions
          set name = $2, description = $3, permission = $4, parameters = $5::jsonb,
              secret_ref = $6, current_version = $7, updated_at = now()
        where id = $1`,
      [
        id,
        value.name,
        value.description ?? "",
        value.permission,
        JSON.stringify(value.parameters ?? []),
        value.secretRef ?? null,
        currentVersion,
      ],
    );
  });
  const affected = await db.one<Row>(
    `select count(*)::int as n from tool_grants where tool_id = $1 and revoked_at is null and version < $2`,
    [id, currentVersion],
  );
  const row = await loadToolDefinitionRow(db, id);
  if (!row) throw new Error("The tool was saved but could not be read back.");
  return {
    tool: await mapToolDefinitionView(db, row),
    previousVersion,
    currentVersion,
    affectedGrants: Number(affected?.n ?? 0),
  };
}

function validRole(value: string): value is ToolRole {
  return Object.prototype.hasOwnProperty.call(TOOL_ROLE_LABELS, value);
}

export async function setToolGrant(db: Db, toolId: string, input: ToolGrantInput): Promise<ToolGrantView> {
  const tool = await loadToolDefinitionRow(db, toolId);
  if (!tool) throw new Error("Unknown tool definition.");
  if (input.scopeKind === "role" && !validRole(input.scopeId)) {
    throw new Error(`Unknown agent role "${input.scopeId}".`);
  }
  if (input.scopeKind === "project") {
    const project = await db.one(`select id from projects where id = $1`, [input.scopeId]);
    if (!project) throw new Error("Unknown project.");
  }
  const version = input.version ?? Number(tool.current_version);
  const versionRow = await db.one(`select version from tool_versions where tool_id = $1 and version = $2`, [
    toolId,
    version,
  ]);
  if (!versionRow) throw new Error(`Version ${version} does not exist for this tool.`);
  await db.rows(
    `insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by)
     values ($1,$2,$3,$4,$5,'local-user')
     on conflict (tool_id, scope_kind, scope_id) do update
       set version = excluded.version, revoked_at = null, revoked_by = null, updated_at = now()`,
    [newId("toolg"), toolId, version, input.scopeKind, input.scopeId],
  );
  const row = await db.one<Row>(
    `select g.*, d.key from tool_grants g join tool_definitions d on d.id = g.tool_id
      where g.tool_id = $1 and g.scope_kind = $2 and g.scope_id = $3`,
    [toolId, input.scopeKind, input.scopeId],
  );
  if (!row) throw new Error("The grant was saved but could not be read back.");
  return mapGrant(row, await projectNames(db));
}

export async function revokeToolGrant(db: Db, grantId: string): Promise<ToolGrantView> {
  const row = await db.one<Row>(
    `select g.*, d.key from tool_grants g join tool_definitions d on d.id = g.tool_id where g.id = $1`,
    [grantId],
  );
  if (!row) throw new Error("Unknown tool grant.");
  await db.rows(
    `update tool_grants set revoked_at = coalesce(revoked_at, now()), revoked_by = coalesce(revoked_by, 'local-user'),
        updated_at = now()
      where id = $1`,
    [grantId],
  );
  const updated = await db.one<Row>(
    `select g.*, d.key from tool_grants g join tool_definitions d on d.id = g.tool_id where g.id = $1`,
    [grantId],
  );
  return mapGrant(updated ?? row, await projectNames(db));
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

/**
 * The names of secrets a definition may reference, never their values.
 *
 * Integration refs are read from the existing project integration config, so
 * the tool library does not introduce a second credential store.
 */
export async function toolSecretRefs(db: Db, projectId: string | null): Promise<ToolSecretRefView[]> {
  const refs: ToolSecretRefView[] = TOOL_ENV_SECRET_NAMES.map((name) => ({
    ref: `env:${name}`,
    label: `${name} (environment)`,
    source: "environment" as const,
    available: Boolean(process.env[name]?.trim()),
  }));
  if (!projectId) return refs;
  const rows = await db.rows<Row>(
    `select provider, name, config from project_integrations
      where project_id = $1 and provider not in ('jev','config') order by created_at asc`,
    [projectId],
  );
  for (const row of rows) {
    const config = asRecord(row.config);
    for (const field of TOOL_INTEGRATION_SECRET_FIELDS) {
      const value = config[field];
      if (typeof value !== "string" || !value.trim()) continue;
      refs.push({
        ref: `integration:${String(row.provider)}:${field}`,
        label: `${String(row.name || row.provider)} — ${field}`,
        source: "integration",
        available: true,
      });
    }
  }
  return refs;
}

/**
 * Resolve a secret reference for availability checks only. Callers must not
 * return `value` from an HTTP route; the public views carry just the ref and a
 * boolean.
 */
export async function resolveToolSecret(
  db: Db,
  projectId: string | null,
  ref: string,
): Promise<{ available: boolean; value: string | null }> {
  const parsed = parseToolSecretRef(ref);
  if (!parsed) return { available: false, value: null };
  if (parsed.kind === "env") {
    const value = process.env[parsed.name]?.trim() ?? "";
    return { available: Boolean(value), value: value || null };
  }
  if (!projectId) return { available: false, value: null };
  const row = await db.one<Row>(
    `select config from project_integrations where project_id = $1 and provider = $2
      order by created_at asc limit 1`,
    [projectId, parsed.provider],
  );
  const value = asRecord(row?.config)[parsed.field];
  return typeof value === "string" && value.trim() ? { available: true, value: value.trim() } : { available: false, value: null };
}

/** The runtime id a tool's handler maps to; exposed for lease construction and tests. */
export function runtimeHandlerFor(key: string): string | null {
  return CORE_HANDLERS.has(key) || pluginTools.has(key) ? key : null;
}
