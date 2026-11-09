import { HARNESS_CATALOG } from "@autopilot/contracts";
import { buildHarnessInstances } from "./harness-instances";
import { listProfiles, settingFields } from "./harness-profiles";
import { providerForRemote } from "./providers";
import type {
  AttentionItem,
  ChangeRequestStatus,
  ConductorSessionSummary,
  DetectedHarness,
  HarnessConfigCandidate,
  HarnessInstance,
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

/**
 * The cached provider reading for a linked change request.
 *
 * It lives in `pr_status` rather than the event log because mergeability is
 * external state: a pattern of reviews and checks can change without anything
 * happening inside Autopilot. A malformed/legacy value is treated as "not read
 * yet", never as mergeable.
 */
export function parseStoredChange(value: unknown): ChangeRequestStatus | null {
  if (!value) return null;
  let parsed: unknown = value;
  if (typeof value === "string") {
    try {
      parsed = JSON.parse(value);
    } catch {
      return null;
    }
  }
  if (!parsed || typeof parsed !== "object") return null;
  const record = parsed as Record<string, unknown>;
  if (
    typeof record.provider !== "string" ||
    typeof record.number !== "number" ||
    typeof record.state !== "string" ||
    typeof record.merged !== "boolean" ||
    typeof record.mergeableState !== "string"
  ) {
    return null;
  }
  // Draft tracking was added after the first cached readings. A reading from
  // before then is not a draft; leaving it undefined would keep every consumer
  // re-deriving the same default.
  return { ...record, draft: record.draft === true } as unknown as ChangeRequestStatus;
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

/**
 * A workstream view used to cost four queries per row, and the desktop
 * attention poller asks for a full snapshot every few seconds. These aliases
 * fold the latest run and its count into the workstream query so a snapshot is
 * two statements regardless of how many workstreams exist.
 */
const LATEST_RUN_COLUMNS = /* sql */ `
  r.id as latest_run_id,
  r.task_id as latest_run_task_id,
  r.attempt as latest_run_attempt,
  r.status as latest_run_status,
  r.adapter as latest_run_adapter,
  r.model as latest_run_model,
  r.runtime_id as latest_run_runtime_id,
  r.branch as latest_run_branch,
  r.worktree_path as latest_run_worktree_path,
  r.summary as latest_run_summary,
  r.error as latest_run_error,
  r.started_at as latest_run_started_at,
  r.finished_at as latest_run_finished_at,
  r.created_at as latest_run_created_at
`;

const WORKSTREAM_SELECT = /* sql */ `
  select w.*, ${LATEST_RUN_COLUMNS},
         (select r.remote_url from repos r where r.id = w.repo_id) as repo_remote_url,
         (select count(*)::int from runs where workstream_id = w.id) as run_count
    from workstreams w
    left join lateral (
      select * from runs where workstream_id = w.id order by created_at desc limit 1
    ) r on true
`;

function mapLatestRun(row: Row): RunView | null {
  if (!row.latest_run_id) return null;
  return mapRun({
    id: row.latest_run_id,
    task_id: row.latest_run_task_id,
    workstream_id: row.id,
    attempt: row.latest_run_attempt,
    status: row.latest_run_status,
    adapter: row.latest_run_adapter,
    model: row.latest_run_model,
    runtime_id: row.latest_run_runtime_id,
    branch: row.latest_run_branch,
    worktree_path: row.latest_run_worktree_path,
    summary: row.latest_run_summary,
    error: row.latest_run_error,
    started_at: row.latest_run_started_at,
    finished_at: row.latest_run_finished_at,
    created_at: row.latest_run_created_at,
  });
}

/**
 * Read the harness/model snapshot of an imported session.
 *
 * It is stored as jsonb because it belongs to the source tool, not to an
 * Autopilot run; a malformed/legacy value is simply absent.
 */
export function parseImportedSession(value: unknown): ConductorSessionSummary | null {
  if (!value) return null;
  let parsed: unknown = value;
  if (typeof value === "string") {
    try {
      parsed = JSON.parse(value);
    } catch {
      return null;
    }
  }
  if (!parsed || typeof parsed !== "object") return null;
  const record = parsed as Record<string, unknown>;
  if (typeof record.id !== "string" || typeof record.harness !== "string") return null;
  return {
    id: record.id,
    harness: record.harness,
    adapter: typeof record.adapter === "string" ? record.adapter : null,
    model: typeof record.model === "string" ? record.model : null,
    sessionId: typeof record.sessionId === "string" ? record.sessionId : null,
  };
}

function mapWorkstreamView(row: Row, attentions: Row[]): WorkstreamView {
  const stats = parseJson(row.stats);
  return {
    id: row.id,
    projectId: row.project_id,
    projectTaskId: row.project_task_id ?? null,
    title: row.title,
    objective: row.objective ?? "",
    status: row.status,
    branch: row.branch,
    baseBranch: row.base_branch,
    repoId: row.repo_id ?? null,
    repoUrl: row.repo_remote_url ?? null,
    source: row.external_source === "conductor" ? "conductor" : null,
    importedSession: parseImportedSession(row.imported_session),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
    prUrl: row.pr_url ?? null,
    prNumber: row.pr_number == null ? null : Number(row.pr_number),
    prProvider: row.pr_provider ?? null,
    changeRequest: parseStoredChange(row.pr_status),
    archived: Boolean(row.archived),
    latestRun: mapLatestRun(row),
    runCount: Number(row.run_count ?? 0),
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

/** One query for every attention row the given workstreams own. */
async function loadAttentions(db: Db, workstreamIds: string[]): Promise<Map<string, Row[]>> {
  const grouped = new Map<string, Row[]>();
  if (workstreamIds.length === 0) return grouped;
  const placeholders = workstreamIds.map((_, index) => `$${index + 1}`).join(", ");
  const rows = await db.rows<Row>(
    `select * from attention_items
      where workstream_id in (${placeholders})
      order by case severity when 'urgent' then 0 when 'normal' then 1 else 2 end, created_at asc`,
    workstreamIds,
  );
  for (const row of rows) {
    const list = grouped.get(row.workstream_id) ?? [];
    list.push(row);
    grouped.set(row.workstream_id, list);
  }
  return grouped;
}

export async function loadWorkstreamView(db: Db, id: string): Promise<WorkstreamView | null> {
  const row = await db.one<Row>(`${WORKSTREAM_SELECT} where w.id = $1`, [id]);
  if (!row) return null;
  const attentions = await loadAttentions(db, [id]);
  return mapWorkstreamView(row, attentions.get(id) ?? []);
}

/**
 * Workstreams for the normal lists exclude archived ones. Pass `archived` to
 * read the archive instead; the two sets are deliberately disjoint.
 */
export async function listWorkstreamViews(db: Db, archived = false): Promise<WorkstreamView[]> {
  const rows = await db.rows<Row>(`${WORKSTREAM_SELECT} where w.archived = $1 order by w.updated_at desc`, [
    archived,
  ]);
  const attentions = await loadAttentions(
    db,
    rows.map((row) => row.id),
  );
  return rows.map((row) => mapWorkstreamView(row, attentions.get(row.id) ?? []));
}

/**
 * Workstreams linked to a set of planning tasks.
 *
 * The board reads many tasks at once, so this keeps the existing single-query
 * projection (latest run + run count) and batches the attention lookup rather
 * than calling `loadWorkstreamView` per task.
 */
export async function listWorkstreamsForProjectTasks(
  db: Db,
  projectTaskIds: string[],
): Promise<WorkstreamView[]> {
  if (projectTaskIds.length === 0) return [];
  const placeholders = projectTaskIds.map((_, index) => `$${index + 1}`).join(", ");
  const rows = await db.rows<Row>(
    `${WORKSTREAM_SELECT} where w.project_task_id in (${placeholders}) and w.archived = false
      order by w.updated_at desc`,
    projectTaskIds,
  );
  const attentions = await loadAttentions(
    db,
    rows.map((row) => row.id),
  );
  return rows.map((row) => mapWorkstreamView(row, attentions.get(row.id) ?? []));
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
                and w.status in ('queued','in_progress','running','needs_action','ready_for_review','ready_to_merge')) as active_workstreams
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
      instances: [],
      settingsFields: settingFields(spec.id),
      sandbox: null,
    });
  }

  for (const runtime of runtimes) {
    const reported = (runtime.capabilities?.harnesses as DetectedHarness[] | undefined) ?? [];
    const found = (runtime.capabilities?.configCandidates as HarnessConfigCandidate[] | undefined) ?? [];
    const sandbox = (runtime.capabilities?.sandbox as HarnessView["sandbox"]) ?? null;
    const rawInstances = runtime.capabilities?.instances;
    const detectedInstances = Array.isArray(rawInstances) ? (rawInstances as HarnessInstance[]) : [];
    for (const candidate of found) {
      const list = candidatesById.get(candidate.harnessId) ?? [];
      if (!list.some((existing) => existing.path === candidate.path)) list.push(candidate);
      candidatesById.set(candidate.harnessId, list);
    }
    for (const harness of reported) {
      const existing = byId.get(harness.id);
      const currentRank = existing && existing.runtimeId ? (STATUS_RANK[existing.status] ?? 0) : 0;
      const instances = detectedInstances
        .filter((instance) => instance && instance.harnessId === harness.id)
        .map((instance) =>
          runtime.status !== "online" && instance.usage?.status === "ok"
            ? {
                ...instance,
                usage: {
                  ...instance.usage,
                  stale: true,
                  detail:
                    instance.usage.detail ?? "The runtime is offline; showing the last reported allowance.",
                },
              }
            : instance,
        );
      if (!existing) {
        byId.set(harness.id, {
          ...harness,
          runtimeId: runtime.id,
          configCandidates: [],
          profiles: profiles.filter((p) => p.harnessId === harness.id),
          instances,
          settingsFields: settingFields(harness.id),
          sandbox,
        });
        continue;
      }
      if ((STATUS_RANK[harness.status] ?? 0) >= currentRank) {
        byId.set(harness.id, {
          ...harness,
          runtimeId: runtime.id,
          configCandidates: [],
          profiles: profiles.filter((p) => p.harnessId === harness.id),
          instances,
          settingsFields: settingFields(harness.id),
          sandbox,
        });
      }
    }
  }

  for (const [id, view] of byId) {
    const harnessProfiles = profiles.filter((profile) => profile.harnessId === id);
    byId.set(id, {
      ...view,
      profiles: harnessProfiles,
      instances: buildHarnessInstances(view, view.instances, harnessProfiles),
      configCandidates: (candidatesById.get(id) ?? []).map((candidate) => ({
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
