import { offeredCapabilities } from "./runtime-capabilities";
import {
  agentsPerComputer,
  HARNESS_CATALOG,
  PROJECT_STAGES,
  billingModeLabel,
  effectiveProjectConfiguration,
  emptyHarnessModelCatalog,
  harnessDefinition,
  workstreamPresentation,
  type CiObservation,
} from "@autopilot/contracts";
import { projectApplications } from "@autopilot/contracts";
import { loadHarnessDefaults } from "./app-settings";
import { ACTIVE_WORKSTREAM_SQL } from "./workstream-activity";
import {
  annotateCredentialReadiness,
  annotateProfileCredentialStatus,
  buildHarnessInstances,
  offlineUsage,
  preferredUsage,
  safeUsage,
  type CredentialReadinessReport,
} from "./harness-instances";
import { accountStates } from "./accounts";
import { listProfiles, settingFields } from "./harness-profiles";
import { safeModelCatalog } from "./model-selection";
import { providerForRemote } from "./providers";
import { localSourcesByRepo } from "./project-vault";
import { runtimeApprovalFields } from "./runtime-identity";
import type {
  AttentionItem,
  ChangeRequestStatus,
  ConductorSessionSummary,
  DetectedHarness,
  HarnessConfigCandidate,
  HarnessInstance,
  HarnessUsage,
  HarnessView,
  ProjectRepositoryView,
  ProjectStage,
  ProjectView,
  RunUsage,
  RunView,
  RuntimeView,
  Snapshot,
  WorkstreamView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { organizationFromRemote } from "./conductor";
import { trackerDriver } from "./trackers";
import { listProjectIntegrationViews } from "./project-integrations";
import { projectRoutingView } from "./jev-routing";

type Row = Record<string, any>;

/** Unknown/legacy values degrade to the stage existing projects had. */
export function projectStageFrom(value: unknown): ProjectStage {
  return PROJECT_STAGES.includes(value as ProjectStage) ? (value as ProjectStage) : "active";
}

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

/**
 * The stored consumption of one run, or null for a run that predates tracking.
 *
 * A row is "recorded" once the usage columns were written, even when every
 * number is null: that is how a harness that cannot report usage is
 * distinguished from a run nobody measured.
 */
export function mapRunUsage(row: Row): RunUsage | null {
  if (row.usage_source == null) return null;
  const value = (raw: unknown): number | null => {
    if (raw == null || raw === "") return null;
    const parsed = Number(raw);
    return Number.isFinite(parsed) ? parsed : null;
  };
  const source = row.usage_source === "harness" || row.usage_source === "platform" ? row.usage_source : "unavailable";
  return {
    inputTokens: value(row.input_tokens),
    outputTokens: value(row.output_tokens),
    costUsd: value(row.cost_usd),
    durationMs: value(row.duration_ms),
    source,
    detail: row.usage_detail ?? null,
    recordedAt: toIso(row.usage_recorded_at),
  };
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
    profileId: row.profile_id ?? null,
    runtimeId: row.runtime_id ?? null,
    branch: row.branch ?? null,
    baseSha: row.base_sha ?? null,
    worktreePath: row.worktree_path ?? null,
    summary: row.summary ?? null,
    error: row.error ?? null,
    startedAt: toIso(row.started_at),
    finishedAt: toIso(row.finished_at),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    billing:
      row.billing_mode === "subscription" || row.billing_mode === "credits"
        ? {
            mode: row.billing_mode,
            label:
              typeof row.billing_label === "string" && row.billing_label
                ? row.billing_label
                : billingModeLabel(row.billing_mode),
            source:
              row.billing_source === "profile" || row.billing_source === "project"
                ? row.billing_source
                : "default",
          }
        : null,
    usage: mapRunUsage(row),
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
    approvalAction: row.approval_action ?? undefined,
    approvalRule: row.approval_rule ?? undefined,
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
  r.profile_id as latest_run_profile_id,
  r.runtime_id as latest_run_runtime_id,
  r.branch as latest_run_branch,
  r.base_sha as latest_run_base_sha,
  r.worktree_path as latest_run_worktree_path,
  r.summary as latest_run_summary,
  r.error as latest_run_error,
  r.started_at as latest_run_started_at,
  r.finished_at as latest_run_finished_at,
  r.input_tokens as latest_run_input_tokens,
  r.output_tokens as latest_run_output_tokens,
  r.cost_usd as latest_run_cost_usd,
  r.duration_ms as latest_run_duration_ms,
  r.usage_source as latest_run_usage_source,
  r.usage_detail as latest_run_usage_detail,
  r.usage_recorded_at as latest_run_usage_recorded_at,
  r.billing_mode as latest_run_billing_mode,
  r.billing_label as latest_run_billing_label,
  r.billing_source as latest_run_billing_source,
  r.created_at as latest_run_created_at
`;

const WORKSTREAM_SELECT = /* sql */ `
  select w.*, ${LATEST_RUN_COLUMNS},
         (select r.remote_url from repos r where r.id = w.repo_id) as repo_remote_url,
         (select r.name from repos r where r.id = w.repo_id) as repo_name,
         (select r.provider from repos r where r.id = w.repo_id) as repo_provider,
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
    profile_id: row.latest_run_profile_id,
    runtime_id: row.latest_run_runtime_id,
    branch: row.latest_run_branch,
    base_sha: row.latest_run_base_sha ?? null,
    worktree_path: row.latest_run_worktree_path,
    summary: row.latest_run_summary,
    error: row.latest_run_error,
    started_at: row.latest_run_started_at,
    finished_at: row.latest_run_finished_at,
    input_tokens: row.latest_run_input_tokens,
    output_tokens: row.latest_run_output_tokens,
    cost_usd: row.latest_run_cost_usd,
    duration_ms: row.latest_run_duration_ms,
    usage_source: row.latest_run_usage_source,
    usage_detail: row.latest_run_usage_detail,
    usage_recorded_at: row.latest_run_usage_recorded_at,
    billing_mode: row.latest_run_billing_mode,
    billing_label: row.latest_run_billing_label,
    billing_source: row.latest_run_billing_source,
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
  const changeRequest = parseStoredChange(row.pr_status);
  const ci = parseCiObservation(row.ci_status);
  const latestRun = mapLatestRun(row);
  const prUrl: string | null = row.pr_url ?? null;
  const prNumber = row.pr_number == null ? null : Number(row.pr_number);
  const archived = Boolean(row.archived);
  return {
    id: row.id,
    projectId: row.project_id,
    projectTaskId: row.project_task_id ?? null,
    title: row.title,
    objective: row.objective ?? "",
    status: row.status,
    branch: row.branch,
    baseBranch: row.base_branch,
    ...(row.kind === "investigation" ? { kind: "investigation" as const } : {}),
    repoId: row.repo_id ?? null,
    repoName: row.repo_name ?? null,
    repoUrl: row.repo_remote_url ?? null,
    repoProvider: row.repo_provider ?? null,
    source: row.external_source === "conductor" ? "conductor" : null,
    importedSession: parseImportedSession(row.imported_session),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
    version: Number(row.version ?? 0),
    prUrl,
    prNumber,
    prProvider: row.pr_provider ?? null,
    changeRequest,
    ci,
    archived,
    latestRun,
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
    presentation: workstreamPresentation({
      status: String(row.status),
      archived,
      branch: String(row.branch ?? ""),
      prNumber,
      prUrl,
      changeRequest,
      ci,
      attentionCount: attentions.length,
      latestRunStatus: latestRun?.status ?? null,
      investigation: row.kind === "investigation",
    }),
  };
}

/** The stored `ci_status`, or null when nothing was observed or it does not parse. */
function parseCiObservation(value: unknown): CiObservation | null {
  const record = parseJson(value);
  if (typeof record.state !== "string") return null;
  const text = (field: unknown) => (typeof field === "string" ? field : null);
  return { state: record.state, status: text(record.status), conclusion: text(record.conclusion), verifiedAt: text(record.verifiedAt) };
}

/** One query for every attention row the given workstreams own. */
async function loadAttentions(db: Db, workstreamIds: string[]): Promise<Map<string, Row[]>> {
  const grouped = new Map<string, Row[]>();
  if (workstreamIds.length === 0) return grouped;
  const placeholders = workstreamIds.map((_, index) => `$${index + 1}`).join(", ");
  const rows = await db.rows<Row>(
    `select a.*, ap.action as approval_action, ap.scope->>'rule' as approval_rule
       from attention_items a left join approvals ap on ap.id = a.approval_id
      where a.workstream_id in (${placeholders})
      order by case a.severity when 'urgent' then 0 when 'normal' then 1 else 2 end, a.created_at asc`,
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


/**
 * The project read model.
 *
 * A project is the container, not the repository: it owns an ordered
 * collection of repositories plus planning tasks and configuration. The repo
 * query is deliberately separate from the project query so adding a second
 * repository never duplicates the project row (which is what a naive join did
 * before this model existed).
 */
export async function listProjectViews(db: Db, projectIds: string[] = []): Promise<ProjectView[]> {
  const harnessDefaults = await loadHarnessDefaults(db);
  const scoped = projectIds.length > 0;
  const placeholders = projectIds.map((_, index) => `$${index + 1}`).join(", ");
  const params = scoped ? projectIds : [];

  const projectRows = await db.rows<Row>(
    `select p.id, p.name, p.slug, p.description, p.stage, p.configuration, p.created_at, p.updated_at,
            p.organization, p.sort_order,
            p.external_source, p.workspace_count, p.open_workspace_count, p.last_active_at,
            (select r.name from repos r where r.project_id = p.id order by r.created_at asc limit 1) as repo_name,
            (select r.remote_url from repos r where r.project_id = p.id order by r.created_at asc limit 1) as remote_url,
            (select r.provider from repos r where r.project_id = p.id order by r.created_at asc limit 1) as provider,
            (select count(*)::int from workstreams w
              where w.project_id = p.id and w.archived = false
                and w.status in (${ACTIVE_WORKSTREAM_SQL})) as active_workstreams
       from projects p
      order by p.sort_order asc, p.created_at asc`,
    [],
  );
  const wanted = new Set(projectIds);
  const rows = scoped ? projectRows.filter((row) => wanted.has(String(row.id))) : projectRows;
  if (rows.length === 0) return [];

  const [repoRows, taskRows] = await Promise.all([
    db.rows<Row>(
      `select r.*,
              (select count(*)::int from workstreams w
                where w.repo_id = r.id and w.archived = false) as workstream_count,
              (select count(*)::int from workstreams w
                where w.repo_id = r.id and w.archived = false
                  and w.status in (${ACTIVE_WORKSTREAM_SQL})) as repo_active_workstreams
         from repos r
        ${scoped ? `where r.project_id in (${placeholders})` : ""}
        order by r.project_id asc, r.sort_order asc, r.created_at asc`,
      params,
    ),
    db.rows<Row>(`select project_id, count(*)::int as task_count from project_tasks group by project_id`),
  ]);

  const localSources = await localSourcesByRepo(
    db,
    repoRows.map((row) => String(row.id)),
  );
  const reposByProject = new Map<string, Row[]>();
  for (const row of repoRows) {
    const list = reposByProject.get(String(row.project_id)) ?? [];
    list.push(row);
    reposByProject.set(String(row.project_id), list);
  }
  const tasksByProject = new Map<string, number>();
  for (const row of taskRows) tasksByProject.set(String(row.project_id), Number(row.task_count ?? 0));

  return Promise.all(
    rows.map(async (r) => {
      const repositories = await Promise.all(
        (reposByProject.get(String(r.id)) ?? []).map(async (repo): Promise<ProjectRepositoryView> => {
          const provider = await providerForRemote(repo.remote_url ?? null, repo.provider ?? null);
          return {
            id: String(repo.id),
            name: String(repo.name),
            remoteUrl: repo.remote_url ?? null,
            hasRemote: Boolean(repo.remote_url),
            provider: provider.id,
            organization: organizationFromRemote(repo.remote_url ?? null),
            defaultBranch: String(repo.default_branch ?? "main"),
            sortOrder: Number(repo.sort_order ?? 0),
            workstreamCount: Number(repo.workstream_count ?? 0),
            activeWorkstreams: Number(repo.repo_active_workstreams ?? 0),
            localSources: localSources.get(String(repo.id)) ?? [],
          };
        }),
      );
      const primary = repositories[0] ?? null;
      // The correlated subqueries stay as a fallback for a project whose
      // repository row could not be read; the collection is authoritative.
      const primaryProvider =
        primary?.provider ?? (await providerForRemote(r.remote_url ?? null, r.provider ?? null)).id;
      const externalSource = r.external_source ?? null;
      const configuration = parseJson(r.configuration);
      const effective = effectiveProjectConfiguration(harnessDefaults, configuration);
      const integrations = await listProjectIntegrationViews(db, String(r.id), trackerDriver);
      return {
        id: r.id,
        name: r.name,
        slug: r.slug,
        stage: projectStageFrom(r.stage),
        description: r.description ?? "",
        repositories,
        repositoryCount: repositories.length,
        repoName: primary?.name ?? null,
        // "Has a remote" is a property of the project's set of repositories,
        // while the provider describes the one a workstream would use (the
        // primary). The workstream itself carries its own repository metadata.
        hasRemote: repositories.some((repo) => repo.hasRemote),
        provider: primaryProvider,
        organization: r.organization ?? primary?.organization ?? null,
        sortOrder: Number(r.sort_order ?? 0),
        source: externalSource === "conductor" ? "conductor" : null,
        active: Number(r.open_workspace_count ?? 0) > 0 || Number(r.active_workstreams ?? 0) > 0,
        activeWorkstreams: Number(r.active_workstreams ?? 0),
        taskCount: tasksByProject.get(String(r.id)) ?? 0,
        configuration,
        applications: projectApplications(configuration),
        effectiveConfiguration: effective.configuration,
        configurationSources: effective.sources,
        routing: await projectRoutingView(db, String(r.id), effective.configuration),
        integrations,
        openWorkspaces: Number(r.open_workspace_count ?? 0),
        totalWorkspaces: Number(r.workspace_count ?? 0),
        lastActiveAt: toIso(r.last_active_at),
        createdAt: toIso(r.created_at) ?? undefined,
        updatedAt: toIso(r.updated_at) ?? undefined,
      };
    }),
  );
}

/** One project with its repository collection. */
export async function loadProjectView(db: Db, id: string): Promise<ProjectView | null> {
  return (await listProjectViews(db, [id]))[0] ?? null;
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
    machineId: typeof r.machine_id === "string" && r.machine_id ? r.machine_id : null,
    os: r.os ?? null,
    arch: r.arch ?? null,
    status: r.status === "online" ? "online" : "offline",
    lastSeen: toIso(r.last_seen),
    createdAt: toIso(r.created_at) ?? new Date().toISOString(),
    capabilities: offeredCapabilities(r.capabilities),
    activeRuns: Number(r.active_runs ?? 0),
    maxConcurrent: agentsPerComputer(r.max_concurrent, parseJson(r.capabilities), process.env.AUTOPILOT_MAX_CONCURRENT_RUNS),
    maxConcurrentSetting: r.max_concurrent === null || r.max_concurrent === undefined ? null : Number(r.max_concurrent),
    publicKey: typeof r.public_key === "string" ? r.public_key : null,
    ...runtimeApprovalFields(r),
  }));
}

const STATUS_RANK: Record<string, number> = { ready: 3, broken: 2, missing: 1 };

/**
 * Harnesses are reported by runtimes, but the UI also needs to show harnesses
 * this platform supports yet nothing has installed. So the catalogue is the
 * spine and runtime reports are overlaid onto it, preferring the healthiest
 * report for the installation. Instances are different: several runtimes can
 * run the same account, so every reported instance is kept and its allowance is
 * keyed by account/credential instead of by machine.
 */
export async function listHarnessViews(db: Db): Promise<HarnessView[]> {
  const [runtimes, stored, states] = await Promise.all([listRuntimeViews(db), listProfiles(db), accountStates(db)]);
  const profiles = stored.map((profile) => ({ ...profile, account: states.get(profile.id) }));
  const byId = new Map<string, HarnessView>();
  const candidatesById = new Map<string, HarnessConfigCandidate[]>();
  const importedPaths = new Set(profiles.map((p) => p.sourcePath).filter(Boolean) as string[]);
  const instancesById = new Map<string, HarnessInstance[]>();
  const readiness = new Map<string, Record<string, CredentialReadinessReport>>();
  const profileUsage = new Map<string, HarnessUsage>();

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
      models: emptyHarnessModelCatalog(`${spec.name} has not reported a live model list yet.`),
    });
  }

  for (const runtime of runtimes) {
    const reported = (runtime.capabilities?.harnesses as DetectedHarness[] | undefined) ?? [];
    const found = (runtime.capabilities?.configCandidates as HarnessConfigCandidate[] | undefined) ?? [];
    const sandbox = (runtime.capabilities?.sandbox as HarnessView["sandbox"]) ?? null;
    const rawInstances = runtime.capabilities?.instances;
    const detectedInstances = Array.isArray(rawInstances) ? (rawInstances as HarnessInstance[]) : [];
    const rawReadiness = runtime.capabilities?.credentialProfiles;
    if (rawReadiness && typeof rawReadiness === "object" && !Array.isArray(rawReadiness)) {
      const reports: Record<string, CredentialReadinessReport> = {};
      for (const [profileId, value] of Object.entries(rawReadiness as Record<string, unknown>)) {
        if (!value || typeof value !== "object") continue;
        const row = value as Record<string, unknown>;
        reports[profileId] = {
          ready: row.ready === true,
          detail: typeof row.detail === "string" ? row.detail : null,
        };
      }
      readiness.set(runtime.id, reports);
    }
    const rawProfileUsage = runtime.capabilities?.profileUsage;
    if (rawProfileUsage && typeof rawProfileUsage === "object" && !Array.isArray(rawProfileUsage)) {
      for (const [profileId, value] of Object.entries(rawProfileUsage as Record<string, unknown>)) {
        const usage = runtime.status !== "online" ? offlineUsage(safeUsage(value)) : safeUsage(value);
        profileUsage.set(profileId, preferredUsage(profileUsage.get(profileId), usage));
      }
    }
    for (const instance of detectedInstances) {
      if (!instance || typeof instance.harnessId !== "string") continue;
      const marked =
        runtime.status !== "online" && instance.usage ? { ...instance, usage: offlineUsage(instance.usage) } : instance;
      const list = instancesById.get(marked.harnessId) ?? [];
      if (!list.some((existing) => existing.id === marked.id)) list.push(marked);
      instancesById.set(marked.harnessId, list);
    }
    for (const candidate of found) {
      const list = candidatesById.get(candidate.harnessId) ?? [];
      if (!list.some((existing) => existing.path === candidate.path)) list.push(candidate);
      candidatesById.set(candidate.harnessId, list);
    }
    for (const harness of reported) {
      const existing = byId.get(harness.id);
      const currentRank = existing && existing.runtimeId ? (STATUS_RANK[existing.status] ?? 0) : 0;
      const instances = instancesById.get(harness.id) ?? [];
      const reportedModels = safeModelCatalog(harness.models);
      // An offline runtime is exactly the "may be stale" case: keep the last
      // reported set so saved choices stay visible, but never present it as
      // freshly checked.
      const models =
        runtime.status !== "online" && reportedModels.models.length > 0 && !reportedModels.stale
          ? {
              ...reportedModels,
              stale: true,
              detail:
                reportedModels.detail ??
                "The runtime is offline; showing the last reported model list, which may be stale.",
            }
          : reportedModels;
      // Reports are already cut down to the catalog, so `existing` is always set.
      if ((STATUS_RANK[harness.status] ?? 0) >= currentRank) {
        byId.set(harness.id, {
          ...harness,
          runtimeId: runtime.id,
          configCandidates: [],
          profiles: profiles.filter((p) => p.harnessId === harness.id),
          instances,
          settingsFields: settingFields(harness.id),
          sandbox,
          models,
        });
      }
    }
  }

  for (const [id, view] of byId) {
    const harnessProfiles = profiles.filter((profile) => profile.harnessId === id);
    const built = buildHarnessInstances(view, instancesById.get(id) ?? view.instances, harnessProfiles, profileUsage);
    // Readiness and usage keys are control-plane annotations, never worker
    // claims: a runtime can only report whether decryption worked.
    const instances = annotateCredentialReadiness(built.instances, harnessProfiles, readiness);
    byId.set(id, {
      ...view,
      definition: harnessDefinition(id),
      profiles: annotateProfileCredentialStatus(harnessProfiles, instances),
      instances,
      found: built.found,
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
