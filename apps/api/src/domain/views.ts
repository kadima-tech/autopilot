import { HARNESS_CATALOG } from "@autopilot/contracts";
import { listProfiles, settingFields } from "./harness-profiles";
import { providerForRemote } from "./providers";
import type {
  AttentionItem,
  DetectedHarness,
  HarnessConfigCandidate,
  HarnessProfile,
  HarnessView,
  ProjectView,
  RunView,
  RuntimeView,
  Snapshot,
  WorkstreamView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";

type Row = Record<string, any>;

function parseJson(value: unknown): any {
  if (value == null) return {};
  if (typeof value === "string") {
    try {
      return JSON.parse(value);
    } catch {
      return {};
    }
  }
  return value;
}

export function mapRun(row: Row): RunView {
  return {
    id: row.id,
    taskId: row.task_id,
    workstreamId: row.workstream_id,
    attempt: Number(row.attempt ?? 1),
    status: row.status,
    adapter: row.adapter,
    model: row.model ?? null,
    runtimeId: row.runtime_id ?? null,
    branch: row.branch ?? null,
    worktreePath: row.worktree_path ?? null,
    summary: row.summary ?? null,
    error: row.error ?? null,
    startedAt: toIso(row.started_at),
    finishedAt: toIso(row.finished_at),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
  };
}

function mapAttention(row: Row): AttentionItem {
  return {
    id: row.id,
    workstreamId: row.workstream_id,
    dedupeKey: row.dedupe_key,
    kind: row.kind,
    severity: row.severity,
    title: row.title,
    detail: row.detail ?? "",
    action: row.action,
    approvalId: row.approval_id ?? undefined,
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
  };
}

export async function loadWorkstreamView(db: Db, id: string): Promise<WorkstreamView | null> {
  const row = await db.one<Row>(`select * from workstreams where id = $1`, [id]);
  if (!row) return null;

  const [latest, countRow, attentions] = await Promise.all([
    db.one<Row>(`select * from runs where workstream_id = $1 order by created_at desc limit 1`, [id]),
    db.one<Row>(`select count(*)::int as n from runs where workstream_id = $1`, [id]),
    db.rows<Row>(
      `select * from attention_items where workstream_id = $1
        order by case severity when 'urgent' then 0 when 'normal' then 1 else 2 end, created_at asc`,
      [id],
    ),
  ]);

  const stats = parseJson(row.stats);
  return {
    id: row.id,
    projectId: row.project_id,
    title: row.title,
    objective: row.objective ?? "",
    status: row.status,
    branch: row.branch,
    baseBranch: row.base_branch,
    repoId: row.repo_id ?? null,
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
    prUrl: row.pr_url ?? null,
    prNumber: row.pr_number == null ? null : Number(row.pr_number),
    prProvider: row.pr_provider ?? null,
    archived: Boolean(row.archived),
    latestRun: latest ? mapRun(latest) : null,
    runCount: Number(countRow?.n ?? 0),
    attentions: attentions.map(mapAttention),
    stats: {
      filesChanged: Number(stats.filesChanged ?? 0),
      additions: Number(stats.additions ?? 0),
      deletions: Number(stats.deletions ?? 0),
      commits: Number(stats.commits ?? 0),
      testsPassed: Number(stats.testsPassed ?? 0),
      testsFailed: Number(stats.testsFailed ?? 0),
      stepsDone: Number(stats.stepsDone ?? 0),
      stepsTotal: Number(stats.stepsTotal ?? 0),
    },
  };
}

/**
 * Workstreams for the normal lists exclude archived ones. Pass `archived` to
 * read the archive instead; the two sets are deliberately disjoint.
 */
export async function listWorkstreamViews(db: Db, archived = false): Promise<WorkstreamView[]> {
  const rows = await db.rows<Row>(`select id from workstreams where archived = $1 order by updated_at desc`, [
    archived,
  ]);
  const views: WorkstreamView[] = [];
  for (const row of rows) {
    const view = await loadWorkstreamView(db, row.id);
    if (view) views.push(view);
  }
  return views;
}

export async function listProjectViews(db: Db): Promise<ProjectView[]> {
  // Correlated subqueries keep one row per project even when the repo model
  // grows to several repositories per project; a join would silently duplicate
  // tabs as soon as that happens.
  const rows = await db.rows<Row>(
    `select p.id, p.name, p.slug, p.organization, p.sort_order,
            p.external_source, p.workspace_count, p.open_workspace_count, p.last_active_at,
            (select r.name from repos r where r.project_id = p.id order by r.created_at asc limit 1) as repo_name,
            (select r.remote_url from repos r where r.project_id = p.id order by r.created_at asc limit 1) as remote_url,
            (select r.provider from repos r where r.project_id = p.id order by r.created_at asc limit 1) as provider,
            (select count(*)::int from workstreams w
              where w.project_id = p.id and w.archived = false
                and w.status in ('queued','running','needs_action','ready_for_review','ready_to_merge')) as active_workstreams
       from projects p
      order by p.sort_order asc, p.created_at asc`,
  );
  return Promise.all(
    rows.map(async (r) => {
      const provider = await providerForRemote(r.remote_url ?? null, r.provider ?? null);
      const openWorkspaces = Number(r.open_workspace_count ?? 0);
      const activeWorkstreams = Number(r.active_workstreams ?? 0);
      const externalSource = r.external_source ?? null;
      return {
        id: r.id,
        name: r.name,
        slug: r.slug,
        repoName: r.repo_name ?? null,
        hasRemote: Boolean(r.remote_url),
        provider: provider.id,
        organization: r.organization ?? null,
        sortOrder: Number(r.sort_order ?? 0),
        source: externalSource === "conductor" ? "conductor" : null,
        active: openWorkspaces > 0 || activeWorkstreams > 0,
        activeWorkstreams,
        openWorkspaces,
        totalWorkspaces: Number(r.workspace_count ?? 0),
        lastActiveAt: toIso(r.last_active_at),
      };
    }),
  );
}

export async function listRuntimeViews(db: Db): Promise<RuntimeView[]> {
  const rows = await db.rows<Row>(
    `select rt.*, (select count(*)::int from leases l where l.runtime_id = rt.id and l.status = 'active') as active_runs
       from runtimes rt order by rt.created_at asc`,
  );
  return rows.map((r) => ({
    id: r.id,
    name: r.name,
    host: r.host ?? null,
    os: r.os ?? null,
    arch: r.arch ?? null,
    status: r.status === "online" ? "online" : "offline",
    lastSeen: toIso(r.last_seen),
    capabilities: parseJson(r.capabilities),
    activeRuns: Number(r.active_runs ?? 0),
  }));
}

const STATUS_RANK: Record<string, number> = { ready: 3, broken: 2, missing: 1 };

/**
 * Harnesses are reported by runtimes, but the UI also needs to show harnesses
 * this platform supports yet nothing has installed. So the catalogue is the
 * spine and runtime reports are overlaid onto it, preferring the healthiest
 * report when several machines disagree.
 */
export async function listHarnessViews(db: Db): Promise<HarnessView[]> {
  const [runtimes, profiles] = await Promise.all([listRuntimeViews(db), listProfiles(db)]);
  const byId = new Map<string, HarnessView>();
  const candidatesById = new Map<string, HarnessConfigCandidate[]>();
  const importedPaths = new Set(profiles.map((p) => p.sourcePath).filter(Boolean) as string[]);

  for (const spec of HARNESS_CATALOG) {
    byId.set(spec.id, {
      id: spec.id,
      name: spec.name,
      installed: false,
      status: "missing",
      path: null,
      others: [],
      version: null,
      adapter: spec.adapter,
      detail: "not detected on any runtime",
      homepage: spec.homepage,
      checkedAt: new Date(0).toISOString(),
      runtimeId: null,
      configCandidates: [],
      profiles: profiles.filter((p) => p.harnessId === spec.id),
      settingsFields: settingFields(spec.id),
    });
  }

  for (const runtime of runtimes) {
    const reported = (runtime.capabilities?.harnesses as DetectedHarness[] | undefined) ?? [];
    const found = (runtime.capabilities?.configCandidates as HarnessConfigCandidate[] | undefined) ?? [];
    for (const candidate of found) {
      const list = candidatesById.get(candidate.harnessId) ?? [];
      if (!list.some((existing) => existing.path === candidate.path)) list.push(candidate);
      candidatesById.set(candidate.harnessId, list);
    }
    for (const harness of reported) {
      const existing = byId.get(harness.id);
      const currentRank = existing && existing.runtimeId ? (STATUS_RANK[existing.status] ?? 0) : 0;
      if (!existing) {
        byId.set(harness.id, {
          ...harness,
          runtimeId: runtime.id,
          configCandidates: [],
          profiles: profiles.filter((p) => p.harnessId === harness.id),
          settingsFields: settingFields(harness.id),
        });
        continue;
      }
      if ((STATUS_RANK[harness.status] ?? 0) >= currentRank) {
        byId.set(harness.id, {
          ...harness,
          runtimeId: runtime.id,
          configCandidates: [],
          profiles: profiles.filter((p) => p.harnessId === harness.id),
          settingsFields: settingFields(harness.id),
        });
      }
    }
  }

  for (const [id, candidates] of candidatesById) {
    const view = byId.get(id);
    if (!view) continue;
    byId.set(id, {
      ...view,
      configCandidates: candidates.map((candidate) => ({
        ...candidate,
        alreadyImported: importedPaths.has(candidate.path),
      })),
    });
  }

  const order = new Map(HARNESS_CATALOG.map((spec, index) => [spec.id, index]));
  return Array.from(byId.values()).sort((a, b) => (order.get(a.id) ?? 99) - (order.get(b.id) ?? 99));
}

export async function currentCursor(db: Db): Promise<number> {
  const row = await db.one<Row>(`select coalesce(max(seq), 0)::int as n from events`);
  return Number(row?.n ?? 0);
}

export async function loadSnapshot(db: Db): Promise<Snapshot> {
  const [cursor, projects, workstreams, runtimes] = await Promise.all([
    currentCursor(db),
    listProjectViews(db),
    listWorkstreamViews(db),
    listRuntimeViews(db),
  ]);
  return { cursor, projects, workstreams, runtimes, now: new Date().toISOString() };
}
