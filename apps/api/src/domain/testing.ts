import type { Db } from "../db";
import { newId } from "./ids";
import type { RepoManager } from "./repo-manager";

/** Enough of RepoManager to create and prepare a task; nothing touches git or the disk. */
export function fakeRepos(root = "/tmp/autopilot-test"): RepoManager {
  return {
    prepareMirror: async () => `${root}/repo.git`,
    hasRef: async () => true,
    createBranch: async () => {},
    revParse: async () => "0".repeat(40),
    homePath: (workstreamId: string) => `${root}/${workstreamId}`,
    fetchBase: async () => ({ ref: "refs/heads/main" }),
  } as unknown as RepoManager;
}

/*
 * The tool library's rows, read and written in SQL. Its routes are the Rust
 * server's (apps/server/src/domain/tools.rs); this API only seeds the catalog
 * and resolves grants into leases, so tests set grants up the way those
 * routes store them.
 */

type Row = Record<string, any>;

export interface StoredToolGrant {
  id: string;
  scopeKind: string;
  scopeId: string;
  version: number;
  revokedAt: string | null;
}

/** A tool definition by key, with its stored grants (revoked ones included). */
export async function storedTool(db: Db, key: string) {
  const tool = await db.one<Row>(`select id, current_version from tool_definitions where key = $1`, [key]);
  if (!tool) throw new Error(`no tool ${key}`);
  const grants = await db.rows<Row>(
    `select id, scope_kind, scope_id, version, revoked_at from tool_grants where tool_id = $1 order by scope_kind, scope_id`,
    [tool.id],
  );
  const versions = await db.one<Row>(`select count(*)::int as n from tool_versions where tool_id = $1`, [tool.id]);
  return {
    id: String(tool.id),
    currentVersion: Number(tool.current_version),
    versions: Number(versions?.n ?? 0),
    grants: grants.map(
      (row): StoredToolGrant => ({
        id: String(row.id),
        scopeKind: String(row.scope_kind),
        scopeId: String(row.scope_id),
        version: Number(row.version),
        revokedAt: row.revoked_at ? String(row.revoked_at) : null,
      }),
    ),
  };
}

/** A tool's live grants as `scopeKind:scopeId`, sorted. */
export async function liveToolGrants(db: Db, key: string): Promise<string[]> {
  const tool = await storedTool(db, key);
  return tool.grants.filter((grant) => !grant.revokedAt).map((grant) => `${grant.scopeKind}:${grant.scopeId}`).sort();
}

/** Grant (or re-grant) a tool to a role or project, at its current version unless one is given. */
export async function grantTool(db: Db, key: string, scopeKind: "role" | "project", scopeId: string, version?: number) {
  const tool = await storedTool(db, key);
  await db.rows(
    `insert into tool_grants (id, tool_id, version, scope_kind, scope_id) values ($1, $2, $3, $4, $5)
     on conflict (tool_id, scope_kind, scope_id) do update
       set version = excluded.version, revoked_at = null, revoked_by = null, updated_at = now()`,
    [newId("toolg"), tool.id, version ?? tool.currentVersion, scopeKind, scopeId],
  );
}

export async function revokeToolGrant(db: Db, grantId: string) {
  await db.rows(`update tool_grants set revoked_at = now(), revoked_by = 'local-user', updated_at = now() where id = $1`, [grantId]);
}

/** A new version of a tool's definition; existing grants stay on the version they name. */
export async function addToolVersion(db: Db, key: string, change: { name: string; description: string }) {
  const tool = await storedTool(db, key);
  const current = await db.one<Row>(`select permission, parameters, secret_ref from tool_definitions where id = $1`, [tool.id]);
  const version = tool.currentVersion + 1;
  await db.rows(
    `insert into tool_versions (id, tool_id, version, name, description, permission, parameters, secret_ref)
     values ($1, $2, $3, $4, $5, $6, $7::jsonb, $8)`,
    [newId("toolv"), tool.id, version, change.name, change.description, current?.permission, JSON.stringify(current?.parameters ?? []), current?.secret_ref ?? null],
  );
  await db.rows(
    `update tool_definitions set name = $2, description = $3, current_version = $4, updated_at = now() where id = $1`,
    [tool.id, change.name, change.description, version],
  );
}
