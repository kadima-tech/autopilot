import { createHash } from "node:crypto";
import {
  normalizeMcpScopes,
  type McpGrantView,
  type McpScope,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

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
