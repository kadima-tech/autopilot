import { normalizeRuntimePublicKey, projectNoteTitle, runtimeFingerprint, type ProjectNoteView } from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "./ids";
import { getProjectNoteView } from "./project-notes";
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

/*
 * Client devices, stored as the Rust server's `device.register` and device
 * routes store them (apps/server/src/domain/client_devices.rs). This API only
 * reads them, to seal the vault key for an approved one.
 */

let devices = 0;

export async function storeClientDevice(
  db: Db,
  input: { name: string; publicKey: string; host?: string; os?: string; arch?: string; machineId?: string },
): Promise<string> {
  const publicKey = normalizeRuntimePublicKey(input.publicKey);
  const fingerprint = publicKey ? runtimeFingerprint(publicKey) : null;
  if (!publicKey || !fingerprint) throw new Error("not an X25519 public key");
  const id = `cdev_test${++devices}`;
  await db.rows(
    `insert into client_devices (id, name, host, os, arch, machine_id, public_key, fingerprint, approval_state, last_seen)
     values ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', now())`,
    [id, input.name, input.host ?? null, input.os ?? null, input.arch ?? null, input.machineId ?? null, publicKey, fingerprint],
  );
  return id;
}

/**
 * The operator's decision about a runtime or a client device, as the Rust
 * server's approvals store it (apps/server/src/domain/approvals.rs). A
 * refused or removed key loses its wrapped copy of the vault key.
 */
export async function decideApproval(db: Db, kind: "runtime" | "device", id: string, state: "approved" | "rejected" | "removed") {
  const table = kind === "runtime" ? "runtimes" : "client_devices";
  const runtimeOnly = kind === "runtime" ? ", legacy_unclaimed = false" : "";
  if (state === "approved") {
    await db.rows(
      `update ${table} set approval_state = 'approved', approved_by = 'local-user', approved_at = now(), rejected_at = null, removed_at = null
         ${kind === "runtime" ? ", key_changed_at = null" : ""}${runtimeOnly} where id = $1`,
      [id],
    );
    return;
  }
  const at = state === "rejected" ? "rejected_at = now()" : "removed_at = now()";
  await db.rows(`update ${table} set approval_state = $2, approved_by = null, approved_at = null, ${at}${runtimeOnly} where id = $1`, [id, state]);
  await db.rows(`delete from credential_vault_recipients where recipient_kind = $1 and recipient_id = $2`, [kind, id]);
}

/*
 * Project notes, stored as the Rust server's note commands store them
 * (apps/server/src/domain/project_notes.rs). This API still promotes and
 * refines notes, and the MCP endpoint and planning read them.
 */

let notes = 0;

export async function storeProjectNote(
  db: Db,
  input: { projectId?: string; title?: string; body?: string; status?: "raw" | "shaping" | "archived"; archivedFrom?: "raw" | "shaping" } = {},
): Promise<ProjectNoteView> {
  const projectId = input.projectId ?? "p1";
  const title = input.title ?? "Onboarding idea";
  const body = input.body ?? "Make the first run feel obvious.";
  const id = `pnote_test${String(++notes).padStart(5, "0")}`;
  const status = input.status ?? "raw";
  await db.rows(
    `insert into project_notes (id, project_id, title, body, status, archived_from, archived_at)
     values ($1, $2, $3, $4, $5, $6, case when $5 = 'archived' then now() end)`,
    [id, projectId, projectNoteTitle(title, body), body, status, status === "archived" ? (input.archivedFrom ?? "raw") : null],
  );
  const note = await getProjectNoteView(db, projectId, id);
  if (!note) throw new Error("the note was not stored");
  return note;
}

/*
 * Settings › Access, written as the Rust server's investigation routes write
 * it (apps/server/src/domain/investigations.rs). This API still runs the
 * agent's investigation tool, which reads these rows.
 */

export async function addInvestigationRule(
  db: Db,
  rule: { level: "user" | "project" | "computer"; behavior: "allow" | "ask" | "deny"; pattern: string; projectId?: string | null; runtimeId?: string | null },
): Promise<string> {
  const id = newId("irl");
  await db.rows(
    `insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by)
     values ($1, $2, $3, $4, $5, $6, $6, 'settings', 'local-user')`,
    [id, rule.level, rule.behavior, rule.pattern, rule.projectId ?? null, rule.runtimeId ?? null],
  );
  return id;
}

/** A target's reach, or its revocation (the next read asks again). */
export async function setInvestigationTarget(db: Db, id: string, change: { reach: "computer" | "project" } | "revoked") {
  if (change === "revoked") await db.rows(`update investigation_targets set state = 'revoked', revoked_at = now() where id = $1`, [id]);
  else await db.rows(`update investigation_targets set reach = $2 where id = $1`, [id, change.reach]);
}

export async function setInvestigationMode(db: Db, projectId: string, mode: "ask" | "acceptReads" | "bypass") {
  await db.rows(
    `update projects set configuration = coalesce(configuration, '{}'::jsonb) || jsonb_build_object('investigateMode', $2::text), updated_at = now() where id = $1`,
    [projectId, mode],
  );
}
