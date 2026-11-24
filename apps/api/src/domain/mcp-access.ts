import { createHash, randomBytes } from "node:crypto";
import {
  MCP_DEFAULT_SCOPES,
  McpClientCreateInputSchema,
  normalizeMcpScopes,
  type McpClientView,
  type McpGrantView,
  type McpScope,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

const TOKEN_PREFIX = "apmcp_";
const TOKEN_BYTES = 32;

/**
 * A refusal is a request the platform understood but would not perform: a
 * missing scope, a revoked grant, an ineligible ticket. It is not a crash, and
 * it is always reported with a readable reason.
 */
export class McpRefusal extends Error {
  constructor(message: string) {
    super(message);
    this.name = "McpRefusal";
  }
}

export function hashMcpToken(token: string): string {
  return createHash("sha256").update(token, "utf8").digest("hex");
}

/** The plaintext token exists only in the creation response. */
export function createMcpToken(): string {
  return `${TOKEN_PREFIX}${randomBytes(TOKEN_BYTES).toString("base64url")}`;
}

/** A stored scope list, as jsonb or its JSON text, read leniently. */
export function scopesOf(value: unknown): McpScope[] {
  const raw = typeof value === "string" ? safeJson(value) : value;
  return normalizeMcpScopes(Array.isArray(raw) ? raw.map(String) : []);
}

function safeJson(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch {
    return [];
  }
}

function grantView(row: Row): McpGrantView {
  return {
    id: String(row.id),
    clientId: String(row.client_id),
    projectId: String(row.project_id),
    projectName: String(row.project_name ?? ""),
    scopes: scopesOf(row.scopes),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
    revokedAt: toIso(row.revoked_at),
  };
}

export function clientView(row: Row, grants: McpGrantView[]): McpClientView {
  return {
    id: String(row.id),
    name: String(row.name),
    tokenPrefix: String(row.token_prefix),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    lastUsedAt: toIso(row.last_used_at),
    revokedAt: toIso(row.revoked_at),
    grants,
  };
}

export async function listMcpClients(db: Db): Promise<McpClientView[]> {
  const clients = await db.rows<Row>(`select * from mcp_clients order by created_at desc, id desc`);
  if (clients.length === 0) return [];
  const grants = await db.rows<Row>(
    `select g.*, p.name as project_name
       from mcp_grants g
       join projects p on p.id = g.project_id
      where g.revoked_at is null
      order by g.created_at asc, g.id asc`,
  );
  const grouped = new Map<string, McpGrantView[]>();
  for (const row of grants) {
    const key = String(row.client_id);
    const list = grouped.get(key) ?? [];
    list.push(grantView(row));
    grouped.set(key, list);
  }
  return clients.map((row) => clientView(row, grouped.get(String(row.id)) ?? []));
}

export async function loadMcpClientView(db: Db, id: string): Promise<McpClientView | null> {
  const row = await db.one<Row>(`select * from mcp_clients where id = $1`, [id]);
  if (!row) return null;
  const grants = await db.rows<Row>(
    `select g.*, p.name as project_name
       from mcp_grants g
       join projects p on p.id = g.project_id
      where g.client_id = $1 and g.revoked_at is null
      order by g.created_at asc, g.id asc`,
    [id],
  );
  return clientView(row, grants.map(grantView));
}

export interface CreateMcpClientResult {
  client: McpClientView;
  token: string;
}

/**
 * Create a client and, optionally, grant it to one project in the same step.
 *
 * The response is the only time the token is available. Nothing returns it in
 * a later list, so an operator cannot accidentally surface it in a UI or log.
 */
export async function createMcpClient(
  db: Db,
  input: unknown,
  actorId = "local-user",
): Promise<CreateMcpClientResult> {
  const parsed = McpClientCreateInputSchema.parse(input);
  if (parsed.projectId) {
    const project = await db.one<Row>(`select id from projects where id = $1`, [parsed.projectId]);
    if (!project) throw new McpRefusal("Unknown project");
  }

  const id = newId("mcp");
  const token = createMcpToken();
  const scopes = parsed.scopes ? normalizeMcpScopes(parsed.scopes) : MCP_DEFAULT_SCOPES;
  await db.tx(async (tx) => {
    await tx.rows(
      `insert into mcp_clients (id, name, token_hash, token_prefix, created_by)
       values ($1,$2,$3,$4,$5)`,
      [id, parsed.name, hashMcpToken(token), token.slice(0, TOKEN_PREFIX.length + 6), actorId],
    );
    if (parsed.projectId) {
      await tx.rows(
        `insert into mcp_grants (id, client_id, project_id, scopes, created_by)
         values ($1,$2,$3,$4::jsonb,$5)`,
        [newId("mcpgrant"), id, parsed.projectId, JSON.stringify(scopes), actorId],
      );
    }
  });

  const client = await loadMcpClientView(db, id);
  if (!client) throw new Error("The MCP client was created but could not be read back.");
  return { client, token };
}

/** Revoke the token and every live grant in one transaction. */
export async function revokeMcpClient(
  db: Db,
  id: string,
  actorId = "local-user",
): Promise<boolean> {
  return db.tx(async (tx) => {
    const revoked = await tx.one<Row>(
      `update mcp_clients
          set revoked_at = now(), revoked_by = $2
        where id = $1 and revoked_at is null
        returning id`,
      [id, actorId],
    );
    if (!revoked) return false;
    await tx.rows(
      `update mcp_grants
          set revoked_at = now(), revoked_by = $2, updated_at = now()
        where client_id = $1 and revoked_at is null`,
      [id, actorId],
    );
    return true;
  });
}

/** Mint a new token and invalidate the old one without changing grants. */
export async function rotateMcpClientToken(
  db: Db,
  id: string,
): Promise<{ client: McpClientView; token: string } | null> {
  const token = createMcpToken();
  const updated = await db.one<Row>(
    `update mcp_clients
        set token_hash = $2, token_prefix = $3
      where id = $1 and revoked_at is null
      returning id`,
    [id, hashMcpToken(token), token.slice(0, TOKEN_PREFIX.length + 6)],
  );
  if (!updated) return null;
  const client = await loadMcpClientView(db, id);
  if (!client) return null;
  return { client, token };
}

/** Upsert a live grant. An empty scope list means "no access", not deletion. */
export async function setMcpGrant(
  db: Db,
  clientId: string,
  projectId: string,
  scopes: readonly string[],
  actorId = "local-user",
): Promise<McpGrantView> {
  const client = await db.one<Row>(
    `select id from mcp_clients where id = $1 and revoked_at is null`,
    [clientId],
  );
  if (!client) throw new McpRefusal("Unknown or revoked MCP client");
  const project = await db.one<Row>(`select id, name from projects where id = $1`, [projectId]);
  if (!project) throw new McpRefusal("Unknown project");
  const normalized = normalizeMcpScopes(scopes);

  const row = await db.one<Row>(
    `insert into mcp_grants (id, client_id, project_id, scopes, created_by)
     values ($1,$2,$3,$4::jsonb,$5)
     on conflict (client_id, project_id) do update
       set scopes = excluded.scopes,
           revoked_at = null,
           revoked_by = null,
           updated_at = now()
     returning *`,
    [newId("mcpgrant"), clientId, projectId, JSON.stringify(normalized), actorId],
  );
  if (!row) throw new Error("The MCP grant could not be saved.");
  const withProject = { ...row, project_name: String((project as Row).name ?? "") };
  return grantView(withProject);
}

export async function revokeMcpGrant(
  db: Db,
  clientId: string,
  projectId: string,
  actorId = "local-user",
): Promise<boolean> {
  const row = await db.one<Row>(
    `update mcp_grants
        set revoked_at = now(), revoked_by = $3, updated_at = now()
      where client_id = $1 and project_id = $2 and revoked_at is null
      returning id`,
    [clientId, projectId, actorId],
  );
  return Boolean(row);
}

/**
 * Resolve a bearer token to a live client.
 *
 * The lookup is by hash; the plaintext token is never stored or compared in
 * application memory after this call. `last_used_at` is best-effort and must
 * never decide whether a call is authorised.
 */
export async function authenticateMcpToken(db: Db, token: string): Promise<Row | null> {
  const raw = String(token ?? "").trim();
  if (!raw || raw.length > 512) return null;
  const row = await db.one<Row>(
    `select * from mcp_clients where token_hash = $1 and revoked_at is null`,
    [hashMcpToken(raw)],
  );
  if (!row) return null;
  await db
    .rows(`update mcp_clients set last_used_at = now() where id = $1`, [row.id])
    .catch(() => {});
  return row;
}

export interface McpGrantAccess {
  grantId: string;
  projectId: string;
  scopes: McpScope[];
}

export async function loadMcpGrant(
  db: Db,
  clientId: string,
  projectId: string,
): Promise<McpGrantAccess | null> {
  const row = await db.one<Row>(
    `select id, project_id, scopes
       from mcp_grants
      where client_id = $1 and project_id = $2 and revoked_at is null`,
    [clientId, projectId],
  );
  if (!row) return null;
  return {
    grantId: String(row.id),
    projectId: String(row.project_id),
    scopes: scopesOf(row.scopes),
  };
}

export async function requireMcpScope(
  db: Db,
  clientId: string,
  projectId: string,
  scope: McpScope,
): Promise<McpGrantAccess> {
  const grant = await loadMcpGrant(db, clientId, projectId);
  if (!grant) {
    throw new McpRefusal("This MCP client has no access to that project.");
  }
  if (!grant.scopes.includes(scope)) {
    throw new McpRefusal(`This MCP client does not have the ${scope} permission for that project.`);
  }
  return grant;
}

export async function recordMcpCall(
  db: Db,
  input: {
    client: Row;
    projectId?: string | null;
    tool: string;
    requestKey?: string | null;
    outcome: "ok" | "refused" | "failed";
    detail?: Record<string, unknown>;
  },
): Promise<void> {
  await db
    .rows(
      `insert into mcp_calls (id, client_id, client_name, project_id, tool, request_key, outcome, detail)
       values ($1,$2,$3,$4,$5,$6,$7,$8::jsonb)`,
      [
        newId("mcpcall"),
        String(input.client.id),
        String(input.client.name),
        input.projectId ?? null,
        input.tool,
        input.requestKey ?? null,
        input.outcome,
        JSON.stringify(input.detail ?? {}),
      ],
    )
    .catch(() => {
      // Audit must not turn a completed action into a client-visible failure.
    });
}

export async function listMcpCalls(
  db: Db,
  options: { clientId?: string; projectId?: string; limit?: number } = {},
): Promise<Row[]> {
  const where: string[] = [];
  const params: unknown[] = [];
  if (options.clientId) {
    params.push(options.clientId);
    where.push(`client_id = $${params.length}`);
  }
  if (options.projectId) {
    params.push(options.projectId);
    where.push(`project_id = $${params.length}`);
  }
  const limit = Number(options.limit ?? 50);
  params.push(Number.isFinite(limit) ? Math.min(200, Math.max(1, Math.floor(limit))) : 50);
  return db.rows<Row>(
    `select * from mcp_calls ${where.length ? `where ${where.join(" and ")}` : ""}
      order by created_at desc, id desc limit $${params.length}`,
    params,
  );
}
