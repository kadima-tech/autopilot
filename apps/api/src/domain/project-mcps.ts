/*
 * A project's own MCP servers and which of its agents may use them.
 *
 * One store, two routes into it: the MCPs tab sends `project.mcp.save`, and
 * the PM proposes `save_mcp`, which applies the same command once the
 * project's autonomy allows it. Credentials are never part of a server row:
 * each is a configuration request in the project's PM conversation, entered
 * through the protected reply and stored in the project credential store
 * (`configuration.ts`). This module only reports whether each one is stored,
 * except to seal the values for a run, to that runtime's key alone. An HTTP
 * server can instead sign in with OAuth (`mcp-oauth.ts`): its tokens are kept
 * in the same store, renewed before a run gets them, and sealed the same way.
 */

import {
  PROJECT_MCP_PM_AGENT,
  ProjectMcpFieldsSchema,
  HARNESS_DEFINITIONS,
  projectMcpCredentialKey,
  projectMcpProblem,
  projectMcpStatus,
  sealBytesForRecipient,
  type ConfigurationRequestView,
  type LeaseMcp,
  type LeaseMcpServer,
  type ProjectMcpAgentView,
  type ProjectMcpAuth,
  type ProjectMcpCredential,
  type ProjectMcpFields,
  type ProjectMcpTransport,
  type ProjectMcpView,
  type ProjectMcpsView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { CONFIG_PROVIDER, createConfigurationRequest, deleteProjectValue, loadConfigurationValue } from "./configuration";
import { newId } from "./ids";
import { forgetMcpOAuth, mcpAccessToken, type OAuthFetch } from "./mcp-oauth";

type Row = Record<string, any>;

export type McpResult<T> = ({ ok: true } & T) | { ok: false; error: string };

/** The project manager's label in the access list. */
const PM_LABEL = "Project manager";

/** The longest error a run may report for one server. */
const REPORT_MAX = 300;

function list(value: unknown): unknown[] {
  if (typeof value === "string") {
    try {
      const parsed = JSON.parse(value);
      return Array.isArray(parsed) ? parsed : [];
    } catch {
      return [];
    }
  }
  return Array.isArray(value) ? value : [];
}

function credentialsOf(value: unknown): ProjectMcpCredential[] {
  return list(value).flatMap((item) => {
    const entry = item as Record<string, unknown>;
    return entry && typeof entry.envVar === "string" ? [{ envVar: entry.envVar, label: String(entry.label ?? entry.envVar) }] : [];
  });
}

function strings(value: unknown): string[] {
  return list(value).filter((item): item is string => typeof item === "string");
}

/**
 * The agents a server can be granted to: the project manager, then every
 * harness whose worker half can hand a run MCP servers, in catalog order.
 */
export function projectMcpAgents(): ProjectMcpAgentView[] {
  const harnesses = HARNESS_DEFINITIONS
    .filter((definition) => definition.mcpServers === true)
    .map((definition) => ({ key: definition.id, label: definition.name }));
  return [...harnesses, { key: PROJECT_MCP_PM_AGENT, label: PM_LABEL }];
}

/** Which credential keys of these servers are stored, in one read. */
async function storedKeys(db: Db, projectId: string): Promise<Set<string>> {
  const rows = await db.rows<Row>(
    `select name, config from project_integrations
      where project_id = $1 and provider = $2 and enabled = true and name like 'mcp:%'`,
    [projectId, CONFIG_PROVIDER],
  );
  const stored = new Set<string>();
  for (const row of rows) {
    const config = typeof row.config === "string" ? JSON.parse(row.config) : row.config;
    if (typeof config?.value === "string" && config.value.length > 0) stored.add(String(row.name));
  }
  return stored;
}

function serverView(row: Row, stored: Set<string>): ProjectMcpView {
  const id = String(row.id);
  const credentials = credentialsOf(row.credentials).map((credential) => ({
    ...credential,
    stored: stored.has(projectMcpCredentialKey(id, credential.envVar)),
  }));
  const lastError = row.last_error == null ? null : String(row.last_error);
  const auth: ProjectMcpAuth = row.auth === "oauth" ? "oauth" : "credentials";
  const oauth =
    auth === "oauth"
      ? {
          connected: row.oauth_connected === true,
          expiresAt: toIso(row.oauth_expires_at),
          error: row.oauth_error == null ? null : String(row.oauth_error),
        }
      : null;
  return {
    id,
    projectId: String(row.project_id),
    name: String(row.name),
    description: String(row.description ?? ""),
    transport: (String(row.transport) === "http" ? "http" : "stdio") as ProjectMcpTransport,
    command: row.command == null ? null : String(row.command),
    args: strings(row.args),
    url: row.url == null ? null : String(row.url),
    credentials,
    auth,
    oauthClientId: row.oauth_client_id == null ? null : String(row.oauth_client_id),
    oauth,
    access: strings(row.access),
    status: projectMcpStatus({
      missingCredentials: credentials.filter((c) => !c.stored).length,
      needsSignIn: oauth !== null && !oauth.connected,
      lastError,
    }),
    lastError,
    lastCheckedAt: toIso(row.last_checked_at),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
  };
}

/** The MCPs tab: every server with its state, and the agents it can grant. Null for an unknown project. */
export async function listProjectMcps(db: Db, projectId: string): Promise<ProjectMcpsView | null> {
  if (!(await db.one(`select id from projects where id = $1`, [projectId]))) return null;
  const rows = await db.rows<Row>(`select * from project_mcp_servers where project_id = $1 order by created_at asc, id asc`, [projectId]);
  const stored = await storedKeys(db, projectId);
  return { projectId, agents: projectMcpAgents(), servers: rows.map((row) => serverView(row, stored)) };
}

export async function loadProjectMcp(db: Db, projectId: string, mcpId: string): Promise<ProjectMcpView | null> {
  const row = await db.one<Row>(`select * from project_mcp_servers where id = $1 and project_id = $2`, [mcpId, projectId]);
  return row ? serverView(row, await storedKeys(db, projectId)) : null;
}

/** Why `access` names an agent the project cannot grant, or null. */
function accessProblem(access: readonly string[]): string | null {
  const known = new Set(projectMcpAgents().map((agent) => agent.key));
  const unknown = access.filter((key) => !known.has(key));
  if (unknown.length === 0) return null;
  return `${unknown.join(", ")} cannot use MCP servers. Choose from: ${[...known].join(", ")}.`;
}

/**
 * Add (no `mcpId`) or change a server. The tab's command and an applied PM
 * proposal both end here, so both routes write the same configuration.
 */
export async function saveProjectMcp(
  db: Db,
  projectId: string,
  mcpId: string | undefined,
  input: unknown,
): Promise<McpResult<{ mcp: ProjectMcpView; created: boolean }>> {
  const parsed = ProjectMcpFieldsSchema.safeParse(input);
  if (!parsed.success) return { ok: false, error: parsed.error.issues[0]?.message ?? "Invalid MCP server" };
  const fields: ProjectMcpFields = { ...parsed.data, access: [...new Set(parsed.data.access)] };
  const problem = projectMcpProblem(fields) ?? accessProblem(fields.access);
  if (problem) return { ok: false, error: problem };
  if (!(await db.one(`select id from projects where id = $1`, [projectId]))) return { ok: false, error: "Unknown project" };
  const clash = await db.one<Row>(
    `select id from project_mcp_servers where project_id = $1 and lower(name) = lower($2) and id <> $3`,
    [projectId, fields.name, mcpId ?? ""],
  );
  if (clash) return { ok: false, error: `This project already has an MCP server called ${fields.name}.` };
  const values = [
    fields.name,
    fields.description,
    fields.transport,
    fields.transport === "stdio" ? fields.command!.trim() : null,
    JSON.stringify(fields.transport === "stdio" ? fields.args : []),
    fields.transport === "http" ? fields.url!.trim() : null,
    JSON.stringify(fields.credentials),
    JSON.stringify(fields.access),
    fields.auth,
    fields.auth === "oauth" ? fields.oauthClientId?.trim() || null : null,
  ];
  if (mcpId) {
    const before = await db.one<Row>(`select * from project_mcp_servers where id = $1 and project_id = $2`, [mcpId, projectId]);
    if (!before) return { ok: false, error: "Unknown MCP server" };
    // A changed way to reach it clears the last run's report, which was about the old one.
    const reached = before.transport !== fields.transport || before.command !== values[3] || before.url !== values[5];
    // A sign-in belongs to one server, client and way of signing in; any change asks for a new one.
    const signIn = reached || before.auth !== fields.auth || (before.oauth_client_id ?? null) !== values[9];
    await db.rows(
      `update project_mcp_servers
          set name = $3, description = $4, transport = $5, command = $6, args = $7::jsonb, url = $8,
              credentials = $9::jsonb, access = $10::jsonb, auth = $11, oauth_client_id = $12, updated_at = now(),
              last_error = case when $13 then null else last_error end,
              last_checked_at = case when $13 then null else last_checked_at end
        where id = $1 and project_id = $2`,
      [mcpId, projectId, ...values, reached],
    );
    if (signIn && before.auth === "oauth") await forgetMcpOAuth(db, projectId, mcpId);
    // Credentials it no longer reads leave the store with it.
    const kept = new Set(fields.credentials.map((credential) => credential.envVar));
    for (const old of credentialsOf(before.credentials)) {
      if (!kept.has(old.envVar)) await forgetCredential(db, projectId, mcpId, old.envVar);
    }
    return { ok: true, mcp: (await loadProjectMcp(db, projectId, mcpId))!, created: false };
  }
  const id = newId("pmcp");
  await db.rows(
    `insert into project_mcp_servers (id, project_id, name, description, transport, command, args, url, credentials, access, auth, oauth_client_id)
     values ($1,$2,$3,$4,$5,$6,$7::jsonb,$8,$9::jsonb,$10::jsonb,$11,$12)`,
    [id, projectId, ...values],
  );
  return { ok: true, mcp: (await loadProjectMcp(db, projectId, id))!, created: true };
}

async function forgetCredential(db: Db, projectId: string, mcpId: string, envVar: string): Promise<void> {
  const key = projectMcpCredentialKey(mcpId, envVar);
  await deleteProjectValue(db, projectId, key);
  await db.rows(
    `update configuration_requests set status = 'revoked', value_scope = null, set_by = null, set_at = null, updated_at = now()
      where project_id = $1 and request_key = $2 and status <> 'revoked'`,
    [projectId, key],
  );
}

/** Remove a server and every credential and token stored for it. */
export async function removeProjectMcp(db: Db, projectId: string, mcpId: string): Promise<McpResult<{ name: string }>> {
  const row = await db.one<Row>(`select * from project_mcp_servers where id = $1 and project_id = $2`, [mcpId, projectId]);
  if (!row) return { ok: false, error: "Unknown MCP server" };
  for (const credential of credentialsOf(row.credentials)) await forgetCredential(db, projectId, mcpId, credential.envVar);
  await forgetMcpOAuth(db, projectId, mcpId);
  await db.rows(`delete from project_mcp_servers where id = $1`, [mcpId]);
  return { ok: true, name: String(row.name) };
}

/** Disconnect an OAuth server: its tokens leave the credential store and it waits for a new sign-in. */
export async function disconnectProjectMcpOAuth(db: Db, projectId: string, mcpId: string): Promise<McpResult<{ mcp: ProjectMcpView }>> {
  const mcp = await loadProjectMcp(db, projectId, mcpId);
  if (!mcp) return { ok: false, error: "Unknown MCP server" };
  if (mcp.auth !== "oauth") return { ok: false, error: `${mcp.name} does not sign in with OAuth.` };
  await forgetMcpOAuth(db, projectId, mcpId);
  return { ok: true, mcp: (await loadProjectMcp(db, projectId, mcpId))! };
}

/** The project's PM conversation, which holds its credential requests; opened when it has none yet. */
async function pmConversation(db: Db, projectId: string): Promise<string> {
  const find = () =>
    db.one<Row>(`select id from planning_conversations where project_id = $1 and kind = 'pm' order by created_at asc, id asc limit 1`, [projectId]);
  const existing = await find();
  if (existing) return String(existing.id);
  await db.rows(`insert into planning_conversations (id, project_id, title, kind) values ($1,$2,$3,'pm')`, [newId("pconv"), projectId, PM_LABEL]);
  return String((await find())!.id);
}

/**
 * A server credential as a configuration request in the project's PM
 * conversation: the protected reply fills it with `config.value.save`, and
 * nothing here ever reads or returns the value.
 */
export async function requestProjectMcpCredential(
  db: Db,
  projectId: string,
  mcpId: string,
  envVar: string,
  turnId: string | null = null,
): Promise<McpResult<{ request: ConfigurationRequestView; created: boolean }>> {
  const mcp = await loadProjectMcp(db, projectId, mcpId);
  if (!mcp) return { ok: false, error: "Unknown MCP server" };
  const credential = mcp.credentials.find((item) => item.envVar === envVar);
  if (!credential) return { ok: false, error: `${mcp.name} does not read ${envVar}.` };
  return createConfigurationRequest(db, {
    projectId,
    conversationId: await pmConversation(db, projectId),
    turnId,
    requestKey: projectMcpCredentialKey(mcpId, envVar),
    name: `${mcp.name} · ${credential.label}`,
    purpose: `The ${credential.label.toLowerCase()} the ${mcp.name} MCP server reads as ${envVar}.`,
    destination: `MCP server ${mcp.name} · ${envVar}`,
    secret: true,
    required: true,
    scope: "project",
  });
}

/** Whether the project manages MCP servers at all: then a run sees only what it is granted. */
async function managesMcps(db: Db, projectId: string): Promise<boolean> {
  return Boolean(await db.one(`select 1 as one from project_mcp_servers where project_id = $1 limit 1`, [projectId]));
}

/**
 * The servers one run may start: those granted to its agent with every
 * credential stored (or, for an OAuth server, a valid token, renewed first
 * when close to expiry), credentials sealed to the runtime that claimed it.
 * Undefined when the project manages no servers, so the harness keeps its own
 * configuration. A server whose credentials cannot reach this runtime is left
 * out rather than started without them.
 */
export async function leaseProjectMcp(
  db: Db,
  projectId: string | null | undefined,
  agent: string | readonly string[],
  runtimePublicKey: string | null,
  fetchImpl?: OAuthFetch,
): Promise<LeaseMcp | undefined> {
  const agents = typeof agent === "string" ? [agent] : agent;
  if (!projectId || !(await managesMcps(db, projectId))) return undefined;
  const view = await listProjectMcps(db, projectId);
  const servers: LeaseMcpServer[] = [];
  const secrets: Record<string, string> = {};
  for (const [index, mcp] of (view?.servers ?? []).entries()) {
    if (!agents.some((key) => mcp.access.includes(key)) || mcp.status === "missing_credentials" || mcp.status === "needs_sign_in") continue;
    if ((mcp.credentials.length > 0 || mcp.auth === "oauth") && !runtimePublicKey) continue;
    const env: LeaseMcpServer["env"] = [];
    let complete = true;
    if (mcp.auth === "oauth") {
      // The worker sends an HTTP server's first variable as its bearer token.
      const token = await mcpAccessToken(db, projectId, mcp.id, fetchImpl);
      if (!token.ok) continue;
      const secret = `AUTOPILOT_MCP_${index + 1}_OAUTH_TOKEN`;
      secrets[secret] = token.token;
      env.push({ name: secret, secret });
    }
    for (const credential of mcp.credentials) {
      const value = await loadConfigurationValue(db, projectId, projectMcpCredentialKey(mcp.id, credential.envVar));
      if (!value) {
        complete = false;
        break;
      }
      const secret = `AUTOPILOT_MCP_${index + 1}_${credential.envVar.toUpperCase()}`;
      secrets[secret] = value;
      env.push({ name: credential.envVar, secret });
    }
    if (!complete) continue;
    servers.push({
      id: mcp.id,
      name: mcp.name,
      transport: mcp.transport,
      ...(mcp.command ? { command: mcp.command } : {}),
      args: mcp.args,
      ...(mcp.url ? { url: mcp.url } : {}),
      env,
    });
  }
  const sealed =
    Object.keys(secrets).length > 0 && runtimePublicKey
      ? await sealBytesForRecipient(new TextEncoder().encode(JSON.stringify(secrets)), runtimePublicKey)
      : undefined;
  return { servers, ...(sealed ? { secrets: sealed } : {}) };
}

/**
 * The servers a worker reported starting, from a raw `run.progress` payload's
 * `mcp` list (`[{ id, error }]`), or null when the event carries none.
 */
export function mcpReportsFrom(payload: unknown): Array<{ id: string; error: string | null }> | null {
  const raw = (payload as Record<string, unknown> | null)?.mcp;
  if (!Array.isArray(raw)) return null;
  return raw.flatMap((item) => {
    const entry = item as Record<string, unknown>;
    if (!entry || typeof entry.id !== "string") return [];
    return [{ id: entry.id, error: typeof entry.error === "string" && entry.error.trim() ? entry.error.trim() : null }];
  });
}

/** What a run observed when it started its servers: an error makes one unavailable; null clears it. */
export async function recordProjectMcpReport(
  db: Db,
  projectId: string,
  reports: ReadonlyArray<{ id: string; error: string | null }>,
): Promise<boolean> {
  let changed = false;
  for (const report of reports) {
    const error = report.error ? report.error.slice(0, REPORT_MAX) : null;
    const rows = await db.rows<Row>(
      `update project_mcp_servers set last_error = $3, last_checked_at = now()
        where id = $1 and project_id = $2 returning id`,
      [report.id, projectId, error],
    );
    changed ||= rows.length > 0;
  }
  return changed;
}
