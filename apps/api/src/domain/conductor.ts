import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import type { ConductorImportStatus, ConductorProjectCandidate } from "@autopilot/contracts";
import type { Db } from "../db";
import { slugify } from "./slug";

type Row = Record<string, any>;

/**
 * A repository as Conductor stores it, joined with the workspace counts that
 * make "actively working on" meaningful before Autopilot has its own runs.
 */
export interface ConductorRepoRow {
  id: string;
  name: string;
  remoteUrl: string | null;
  rootPath: string | null;
  defaultBranch: string;
  displayOrder: number;
  hidden: boolean;
  workspaceCount: number;
  openWorkspaceCount: number;
  lastActiveAt: string | null;
}

export interface ExistingProjectRow {
  id: string;
  slug: string;
  organization: string | null;
  externalSource: string | null;
  externalId: string | null;
  remoteUrl: string | null;
}

const CATALOG_SQL = /* sql */ `
select
  r.id                    as id,
  r.name                  as name,
  r.remote_url            as remote_url,
  r.root_path             as root_path,
  coalesce(r.default_branch, 'main') as default_branch,
  coalesce(r.display_order, 0)       as display_order,
  coalesce(r.hidden, 0)              as hidden,
  count(w.local_id)                  as workspace_count,
  coalesce(sum(case
    when w.local_id is not null
     and coalesce(w.state, 'active') != 'archived'
     and coalesce(w.DEPRECATED_archived, 0) = 0
    then 1 else 0 end), 0)           as open_workspace_count,
  max(case
    when w.local_id is not null
     and coalesce(w.state, 'active') != 'archived'
     and coalesce(w.DEPRECATED_archived, 0) = 0
    then w.updated_at else null end) as last_active_at
from repos r
left join workspaces w on w.repository_id = r.id
group by r.id
order by coalesce(r.display_order, 0) asc, r.name asc
`;

/**
 * Conductor keeps its catalog in Application Support on macOS. The path is
 * overridable so tests and preview installs can point at a fixture.
 */
export function conductorDbCandidates(
  env: NodeJS.ProcessEnv = process.env,
  home: string = os.homedir(),
): string[] {
  const candidates = [
    env.CONDUCTOR_DB_PATH?.trim(),
    path.join(home, "Library", "Application Support", "com.conductor.app", "conductor.db"),
    path.join(home, "Library", "Application Support", "Conductor", "conductor.db"),
  ].filter(Boolean) as string[];
  return [...new Set(candidates)];
}

export function findConductorDb(
  env: NodeJS.ProcessEnv = process.env,
  home: string = os.homedir(),
): string | null {
  return conductorDbCandidates(env, home).find((candidate) => existsSync(candidate)) ?? null;
}

async function readWithNodeSqlite(dbPath: string, sql: string): Promise<Row[]> {
  // Dynamic import keeps the optional built-in off the module graph on Node
  // versions that predate node:sqlite; the CLI fallback below still works.
  const sqlite: any = await import("node:sqlite");
  const database = new sqlite.DatabaseSync(dbPath, { readOnly: true, timeout: 1500 });
  try {
    return database.prepare(sql).all() as Row[];
  } finally {
    database.close();
  }
}

function readWithSqliteCli(dbPath: string, sql: string): Promise<Row[]> {
  return new Promise((resolve, reject) => {
    // immutable=1 avoids touching the live 2.4 GB catalog Conductor may be
    // using, and works even when the process cannot create a journal next to it.
    execFile(
      "sqlite3",
      ["-json", `file:${dbPath}?immutable=1`, sql],
      { maxBuffer: 32 * 1024 * 1024 },
      (err, stdout) => {
        if (err) {
          reject(err);
          return;
        }
        const text = stdout.trim();
        if (!text) {
          resolve([]);
          return;
        }
        try {
          const parsed = JSON.parse(text);
          resolve(Array.isArray(parsed) ? parsed : []);
        } catch (parseError) {
          reject(parseError);
        }
      },
    );
  });
}

/**
 * Read the repository catalog. `node:sqlite` is attempted first; when the live
 * database cannot be opened read-only (WAL/journal permissions are common on
 * macOS), the system sqlite3 CLI is used with `immutable=1` against the same
 * file. Both paths are read-only.
 */
export async function readConductorRepos(dbPath: string): Promise<ConductorRepoRow[]> {
  let rows: Row[];
  try {
    rows = await readWithNodeSqlite(dbPath, CATALOG_SQL);
  } catch {
    rows = await readWithSqliteCli(dbPath, CATALOG_SQL);
  }

  return rows.map((row) => ({
    id: String(row.id),
    name: String(row.name ?? "Untitled repository"),
    remoteUrl: row.remote_url ? String(row.remote_url) : null,
    rootPath: row.root_path ? String(row.root_path) : null,
    defaultBranch: String(row.default_branch || "main"),
    displayOrder: Number(row.display_order ?? 0),
    hidden: Number(row.hidden ?? 0) !== 0,
    workspaceCount: Number(row.workspace_count ?? 0),
    openWorkspaceCount: Number(row.open_workspace_count ?? 0),
    lastActiveAt: row.last_active_at ? String(row.last_active_at) : null,
  }));
}

function remoteParts(remoteUrl: string | null): { host: string; path: string } | null {
  if (!remoteUrl) return null;
  const value = remoteUrl.trim().replace(/\.git$/i, "");
  if (!value) return null;

  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(value)) {
    try {
      const parsed = new URL(value);
      const repoPath = parsed.pathname.replace(/^\/+/, "");
      if (!parsed.hostname || !repoPath) return null;
      return { host: parsed.hostname, path: repoPath };
    } catch {
      return null;
    }
  }

  // scp-style: git@github.com:owner/repo
  const scp = /^(?:[^@/]+@)?([^:/]+):(.+)$/.exec(value);
  if (scp) return { host: scp[1]!, path: scp[2]!.replace(/^\/+/, "") };

  return null;
}

/**
 * Organization is the remote owner/group. That is the thing the user actually
 * filters by, and it works even though Conductor's local catalog leaves its
 * cloud `organization_id` null.
 */
export function organizationFromRemote(remoteUrl: string | null): string | null {
  const parts = remoteParts(remoteUrl);
  if (!parts) return null;
  const owner = parts.path.split("/").filter(Boolean)[0];
  return owner ? decodeURIComponent(owner) : null;
}

/** Stable form for comparing remotes across https, ssh and scp spellings. */
export function normalizeRemoteUrl(remoteUrl: string | null): string | null {
  const parts = remoteParts(remoteUrl);
  if (!parts) return null;
  return `${parts.host.toLowerCase()}/${parts.path.toLowerCase()}`;
}

/** A main checkout or linked worktree both have a `.git` entry. */
function isGitCheckout(candidatePath: string): boolean {
  return existsSync(path.join(candidatePath, ".git"));
}

export function buildConductorCandidates(
  rows: ConductorRepoRow[],
  existing: ExistingProjectRow[],
  rootPathExists: (candidate: string) => boolean = isGitCheckout,
): ConductorProjectCandidate[] {
  const byExternal = new Map<string, ExistingProjectRow>();
  const byRemote = new Map<string, ExistingProjectRow>();
  for (const project of existing) {
    if (project.externalSource && project.externalId) {
      byExternal.set(`${project.externalSource}:${project.externalId}`, project);
    }
    const normalized = normalizeRemoteUrl(project.remoteUrl);
    if (normalized) byRemote.set(normalized, project);
  }

  return rows.map((row) => {
    const organization = organizationFromRemote(row.remoteUrl);
    const normalizedRemote = normalizeRemoteUrl(row.remoteUrl);
    const alreadyImported =
      byExternal.get(`conductor:${row.id}`) ?? (normalizedRemote ? byRemote.get(normalizedRemote) : undefined) ?? null;
    const pathExists = row.rootPath ? rootPathExists(row.rootPath) : false;
    const reason =
      !row.remoteUrl && !pathExists
        ? "The Conductor checkout is missing and the repository has no remote to clone."
        : !pathExists && row.remoteUrl
          ? "The local checkout is missing; the mirror will be cloned from the remote."
          : null;
    const available = Boolean(row.remoteUrl || pathExists);

    return {
      externalId: row.id,
      name: row.name,
      slug: slugify(row.name),
      organization,
      remoteUrl: row.remoteUrl,
      rootPath: row.rootPath,
      rootPathExists: pathExists,
      defaultBranch: row.defaultBranch,
      workspaceCount: row.workspaceCount,
      openWorkspaceCount: row.openWorkspaceCount,
      lastActiveAt: row.lastActiveAt,
      hidden: row.hidden,
      available,
      alreadyImported: Boolean(alreadyImported),
      existingProjectId: alreadyImported?.id ?? null,
      reason,
    };
  });
}

function emptyStatus(dbPath: string | null, detail: string): ConductorImportStatus {
  return {
    available: false,
    dbPath,
    detail,
    candidates: [],
    organizations: [],
    counts: { projects: 0, openProjects: 0, alreadyImported: 0 },
    checkedAt: new Date().toISOString(),
  };
}

/** Detection + candidate list for the import dialog. */
export async function loadConductorImportStatus(db: Db): Promise<ConductorImportStatus> {
  const dbPath = findConductorDb();
  if (!dbPath) {
    const tried = conductorDbCandidates().join(", ");
    return emptyStatus(null, `No Conductor database found. Looked in ${tried}.`);
  }

  let rows: ConductorRepoRow[];
  try {
    rows = await readConductorRepos(dbPath);
  } catch (err) {
    return emptyStatus(dbPath, `Could not read the Conductor database: ${err instanceof Error ? err.message : String(err)}`);
  }

  const existingRows = await db.rows<Row>(
    `select p.id, p.slug, p.organization, p.external_source, p.external_id, r.remote_url
       from projects p
       left join repos r on r.project_id = p.id
      order by p.created_at asc`,
  );
  const existing: ExistingProjectRow[] = existingRows.map((row) => ({
    id: row.id,
    slug: row.slug,
    organization: row.organization ?? null,
    externalSource: row.external_source ?? null,
    externalId: row.external_id ?? null,
    remoteUrl: row.remote_url ?? null,
  }));

  const candidates = buildConductorCandidates(rows, existing);
  const organizations = [
    ...new Set(candidates.map((candidate) => candidate.organization).filter(Boolean) as string[]),
  ].sort((a, b) => a.localeCompare(b));
  const openProjects = candidates.filter((candidate) => candidate.openWorkspaceCount > 0).length;
  const imported = candidates.filter((candidate) => candidate.alreadyImported).length;

  return {
    available: true,
    dbPath,
    detail: `Found ${candidates.length} Conductor repositories (${openProjects} with open workspaces).`,
    candidates,
    organizations,
    counts: { projects: candidates.length, openProjects, alreadyImported: imported },
    checkedAt: new Date().toISOString(),
  };
}
