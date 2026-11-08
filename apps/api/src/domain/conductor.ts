import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import type {
  ConductorImportStatus,
  ConductorProjectCandidate,
  ConductorWorkspaceSummary,
  EventInput,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "./ids";
import { slugify } from "./slug";

type Row = Record<string, any>;

/**
 * A Conductor workspace (worktree) as stored in its catalog. `name` is the
 * directory label, while `branch` is the review unit the user recognises.
 */
export interface ConductorWorkspaceRow extends ConductorWorkspaceSummary {
  repositoryId: string;
}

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
  /** Attached by loadConductorImportStatus after reading the workspace table. */
  workspaces?: ConductorWorkspaceRow[];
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
     and lower(coalesce(w.state, 'active')) != 'archived'
     and coalesce(w.DEPRECATED_archived, 0) = 0
    then 1 else 0 end), 0)           as open_workspace_count,
  max(case
    when w.local_id is not null
     and lower(coalesce(w.state, 'active')) != 'archived'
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

async function readSqliteRows(dbPath: string, sql: string): Promise<Row[]> {
  try {
    return await readWithNodeSqlite(dbPath, sql);
  } catch {
    return await readWithSqliteCli(dbPath, sql);
  }
}

/**
 * Read the repository catalog. `node:sqlite` is attempted first; when the live
 * database cannot be opened read-only (WAL/journal permissions are common on
 * macOS), the system sqlite3 CLI is used with `immutable=1` against the same
 * file. Both paths are read-only.
 */
export async function readConductorRepos(dbPath: string): Promise<ConductorRepoRow[]> {
  const rows = await readSqliteRows(dbPath, CATALOG_SQL);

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

function firstText(...values: unknown[]): string | null {
  for (const value of values) {
    if (typeof value === "string" && value.trim()) return value.trim();
    if (typeof value === "number" && Number.isFinite(value)) return String(value);
  }
  return null;
}

function workspaceColumns(info: Row[]): Map<string, string> {
  const columns = new Map<string, string>();
  for (const column of info) {
    const name = firstText(column.name);
    if (name) columns.set(name.toLowerCase(), name);
  }
  return columns;
}

/** Select the first column that exists, aliased to a stable name. */
function workspaceColumn(
  columns: Map<string, string>,
  aliases: string[],
  alias: string,
  fallback = "null",
): string {
  for (const candidate of aliases) {
    const actual = columns.get(candidate.toLowerCase());
    if (actual) return `"${actual.replace(/"/g, '""')}" as ${alias}`;
  }
  return `${fallback} as ${alias}`;
}

/**
 * Read individual workspaces from Conductor's catalog.
 *
 * Conductor's schema has changed across releases, so the columns are discovered
 * first and only the ones that exist are selected. The required keys are the
 * workspace id and its repository; everything else has a safe fallback.
 */
export async function readConductorWorkspaces(dbPath: string): Promise<ConductorWorkspaceRow[]> {
  const info = await readSqliteRows(dbPath, "pragma table_info(workspaces)");
  const columns = workspaceColumns(info);
  if (columns.size === 0) return [];

  const select = [
    workspaceColumn(columns, ["local_id", "localid", "workspace_id", "workspaceid", "id"], "local_id"),
    workspaceColumn(
      columns,
      ["repository_id", "repositoryid", "repo_id", "repoid", "repository"],
      "repository_id",
    ),
    workspaceColumn(
      columns,
      [
        "name",
        "title",
        "display_name",
        "displayname",
        "workspace_name",
        "workspacename",
        "directory",
        "directory_name",
        "directoryname",
      ],
      "name",
    ),
    workspaceColumn(columns, ["branch", "branch_name", "branchname", "git_branch", "gitbranch"], "branch"),
    workspaceColumn(
      columns,
      ["base_branch", "basebranch", "base", "base_ref", "baseref", "default_branch", "defaultbranch"],
      "base_branch",
    ),
    workspaceColumn(
      columns,
      ["path", "worktree_path", "worktreepath", "directory", "directory_name", "directoryname"],
      "path",
    ),
    workspaceColumn(columns, ["state", "status", "workspace_state", "workspacestate"], "state", "'active'"),
    workspaceColumn(
      columns,
      ["deprecated_archived", "deprecatedarchived", "is_archived", "isarchived", "archived"],
      "deprecated_archived",
      "0",
    ),
    workspaceColumn(columns, ["updated_at", "updatedat", "last_active_at", "lastactiveat"], "updated_at"),
  ];

  const rows = await readSqliteRows(dbPath, `select ${select.join(", ")} from workspaces`);
  return rows.flatMap((row) => {
    const id = firstText(row.local_id);
    if (!id) return [];
    const branch = firstText(row.branch, row.local_id) ?? id;
    const name = firstText(row.name, branch) ?? id;
    const state = firstText(row.state) ?? "active";
    const workspace: ConductorWorkspaceRow = {
      id,
      repositoryId: firstText(row.repository_id) ?? "",
      name,
      branch,
      baseBranch: firstText(row.base_branch),
      path: firstText(row.path),
      state,
      archived:
        Number(row.deprecated_archived ?? 0) !== 0 || state.toLowerCase() === "archived",
      updatedAt: firstText(row.updated_at),
    };
    return [workspace];
  });
}

function openConductorWorkspace(workspace: ConductorWorkspaceSummary): boolean {
  return !workspace.archived && workspace.state.trim().toLowerCase() !== "archived";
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
    const workspaces: ConductorWorkspaceSummary[] = (row.workspaces ?? []).map((workspace) => ({
      id: workspace.id,
      name: workspace.name,
      branch: workspace.branch,
      baseBranch: workspace.baseBranch,
      path: workspace.path,
      state: workspace.state,
      archived: workspace.archived,
      updatedAt: workspace.updatedAt,
    }));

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
      workspaces,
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

  // A workspace read failing must not hide the repositories that did load;
  // the counts still come from the repository catalog.
  let workspaceRows: ConductorWorkspaceRow[] = [];
  try {
    workspaceRows = await readConductorWorkspaces(dbPath);
  } catch {
    workspaceRows = [];
  }
  const workspacesByRepo = new Map<string, ConductorWorkspaceRow[]>();
  for (const workspace of workspaceRows) {
    const list = workspacesByRepo.get(workspace.repositoryId) ?? [];
    list.push(workspace);
    workspacesByRepo.set(workspace.repositoryId, list);
  }
  for (const row of rows) row.workspaces = workspacesByRepo.get(row.id) ?? [];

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

export interface ConductorSyncResult {
  /** Projects whose Conductor counts were refreshed. */
  projects: number;
  /** Workstreams created by this sync. */
  workstreams: number;
  /** Existing imported workstreams whose metadata or placeholder state was repaired. */
  repaired: number;
  /** Import-history events appended to workstreams that had no timeline yet. */
  history: number;
}

/**
 * Append the import event through the event store, so the projection and any
 * connected clients see the new history immediately. Sync owns the rows; the
 * event store owns the log.
 */
export type ConductorEventAppender = (workstreamId: string, event: EventInput) => Promise<void>;

/**
 * Import the open workspaces of already-registered Conductor projects as
 * Autopilot workstreams.
 *
 * Import is additive and idempotent: a workstream is keyed by
 * (`conductor`, Conductor local id), so editing a project's counts or opening
 * the app again cannot duplicate rows. Closed/archived Conductor workspaces are
 * not newly adopted; a workstream the user archived in Autopilot keeps that
 * decision.
 *
 * Sync also repairs rows imported before the projection existed. Those rows
 * were written with the placeholder status `queued` and no events, so they
 * never showed the workspace's history and looked like a stuck run. For any
 * imported workstream with no Autopilot runs we refresh its metadata, move the
 * placeholder state to `imported`, and append a `workstream.imported` event.
 * A branch that already has runs is left alone: its history is anchored to it.
 */
export async function syncConductorWorkspaces(
  db: Db,
  appendEvent: ConductorEventAppender,
  options: { candidates?: ConductorProjectCandidate[]; projectIds?: string[] } = {},
): Promise<ConductorSyncResult> {
  const projectIds = new Set(options.projectIds ?? []);
  const projectRows = await db.rows<Row>(
    `select p.id, p.external_id,
            (select r.id from repos r where r.project_id = p.id order by r.created_at asc limit 1) as repo_id
       from projects p
      where p.external_source = 'conductor' and p.external_id is not null`,
  );
  const targets = projectRows.filter((row) => projectIds.size === 0 || projectIds.has(String(row.id)));
  if (targets.length === 0) return { projects: 0, workstreams: 0, repaired: 0, history: 0 };

  let candidates = options.candidates;
  if (!candidates) {
    const status = await loadConductorImportStatus(db);
    if (!status.available) return { projects: 0, workstreams: 0, repaired: 0, history: 0 };
    candidates = status.candidates;
  }
  const byExternalId = new Map<string, ConductorProjectCandidate>();
  for (const candidate of candidates ?? []) byExternalId.set(candidate.externalId, candidate);

  const pendingHistory: Array<{
    workstreamId: string;
    workspace: ConductorWorkspaceSummary;
    candidate: ConductorProjectCandidate;
  }> = [];

  let projects = 0;
  let workstreams = 0;
  let repaired = 0;
  await db.tx(async (tx) => {
    for (const project of targets) {
      const candidate = byExternalId.get(String(project.external_id));
      if (!candidate) continue;
      projects += 1;

      await tx.rows(
        `update projects
            set workspace_count = $2, open_workspace_count = $3, last_active_at = $4::timestamptz
          where id = $1`,
        [project.id, candidate.workspaceCount, candidate.openWorkspaceCount, candidate.lastActiveAt],
      );

      const existingRows = await tx.rows<Row>(
        `select w.id, w.external_id, w.title, w.branch, w.base_branch,
                exists(select 1 from runs r where r.workstream_id = w.id) as has_runs,
                exists(select 1 from events e where e.workstream_id = w.id) as has_events
           from workstreams w
          where w.project_id = $1 and w.external_source = 'conductor'`,
        [project.id],
      );
      const existing = new Map<string, Row>();
      for (const row of existingRows) existing.set(String(row.external_id), row);

      for (const workspace of candidate.workspaces ?? []) {
        const title = workspace.name || workspace.branch || workspace.id;
        const branch = workspace.branch || workspace.id;
        const baseBranch = workspace.baseBranch || candidate.defaultBranch;
        const current = existing.get(workspace.id);

        // New arrivals follow Conductor: closed workspaces are not adopted.
        // An existing row is still repaired, though — a workspace the user
        // imported earlier may have been archived in Conductor since, and its
        // placeholder state/history must not stay wrong forever.
        if (!current && !openConductorWorkspace(workspace)) continue;

        if (current) {
          const hasRuns = Boolean(current.has_runs);
          const hasEvents = Boolean(current.has_events);

          // Only rows exactly as the first importer left them are repaired:
          // no runs and no event log. A row with any activity has real history
          // (and possibly a pending approval); never rewrite that.
          if (!hasRuns && !hasEvents) {
            await tx.rows(
              `update workstreams
                  set title = $2,
                      branch = $3,
                      base_branch = $4,
                      status = 'imported',
                      updated_at = coalesce($5::timestamptz, now())
                where id = $1`,
              [current.id, title, branch, baseBranch, workspace.updatedAt],
            );
            repaired += 1;
            pendingHistory.push({ workstreamId: String(current.id), workspace, candidate });
          }
          continue;
        }

        const inserted = await tx.rows<Row>(
          `insert into workstreams
             (id, project_id, repo_id, title, objective, status, branch, base_branch,
              external_source, external_id, created_at, updated_at)
           values ($1,$2,$3,$4,'','imported',$5,$6,'conductor',$7,
                   coalesce($8::timestamptz, now()), coalesce($9::timestamptz, now()))
           on conflict (external_source, external_id) do nothing
           returning id`,
          [
            newId("ws"),
            project.id,
            project.repo_id ?? null,
            title,
            branch,
            baseBranch,
            workspace.id,
            workspace.updatedAt,
            workspace.updatedAt,
          ],
        );
        if (inserted.length === 0) continue;
        workstreams += 1;
        pendingHistory.push({ workstreamId: String(inserted[0]!.id), workspace, candidate });
      }
    }
  });

  for (const item of pendingHistory) {
    await appendEvent(item.workstreamId, {
      type: "workstream.imported",
      payload: {
        source: "conductor",
        workspaceId: item.workspace.id,
        workspaceName: item.workspace.name || item.workspace.branch || item.workspace.id,
        branch: item.workspace.branch || item.workspace.id,
        baseBranch: item.workspace.baseBranch || item.candidate.defaultBranch,
        state: item.workspace.state,
      },
    });
  }

  return { projects, workstreams, repaired, history: pendingHistory.length };
}
