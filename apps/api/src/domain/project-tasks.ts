import type {
  ImageOutput,
  ProjectIntegrationView,
  ProjectTaskStatus,
  ProjectTaskSummary,
  ProjectTaskView,
  ProjectTaskWorkstreamView,
  WorkstreamView,
} from "@autopilot/contracts";
import { PROJECT_TASK_STATUSES, parseImageOutputs, projectTaskDelivery } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { integrationDriver } from "./integration-providers";
import { mapProjectIntegrationView } from "./project-integrations";
import { listWorkstreamsForProjectTasks } from "./views";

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

interface RunResult {
  summary: string | null;
  images: ImageOutput[];
  diffstat: { files: number; additions: number; deletions: number } | null;
}

function parseRunResult(payload: unknown): RunResult {
  const value = parseJson(payload) as Record<string, unknown>;
  const summary = typeof value.summary === "string" ? value.summary.trim() : "";
  const images = parseImageOutputs(value.images);
  const raw = value.diffstat;
  let diffstat: RunResult["diffstat"] = null;
  if (raw && typeof raw === "object") {
    const stats = raw as Record<string, unknown>;
    if (
      typeof stats.files === "number" &&
      typeof stats.additions === "number" &&
      typeof stats.deletions === "number"
    ) {
      diffstat = { files: stats.files, additions: stats.additions, deletions: stats.deletions };
    }
  }
  return { summary: summary || null, images, diffstat };
}

/**
 * The latest `run.completed` result for each linked workstream.
 *
 * One query for the whole board: results are what make a card readable without
 * opening the detail view, so fetching them per card would turn a board refresh
 * into N+1 queries. `distinct on` is portable to both PGlite and Postgres.
 */
async function loadRunResults(db: Db, workstreamIds: string[]): Promise<Map<string, RunResult>> {
  const results = new Map<string, RunResult>();
  if (workstreamIds.length === 0) return results;
  const placeholders = workstreamIds.map((_, index) => `$${index + 1}`).join(", ");
  const rows = await db.rows<Row>(
    `select distinct on (workstream_id) workstream_id, payload
       from events
      where workstream_id in (${placeholders}) and type = 'run.completed'
      order by workstream_id, seq desc`,
    workstreamIds,
  );
  for (const row of rows) {
    results.set(String(row.workstream_id), parseRunResult(row.payload));
  }
  return results;
}

function mapWorkstream(ws: WorkstreamView, result?: RunResult): ProjectTaskWorkstreamView {
  return {
    id: ws.id,
    title: ws.title,
    status: ws.status,
    branch: ws.branch,
    updatedAt: ws.updatedAt,
    prUrl: ws.prUrl,
    prNumber: ws.prNumber,
    prProvider: ws.prProvider,
    changeRequest: ws.changeRequest ?? null,
    latestRun: ws.latestRun,
    runCount: ws.runCount,
    stats: ws.stats,
    resultSummary: result?.summary ?? (ws.latestRun?.status === "completed" ? ws.latestRun.summary : null),
    resultImages: result?.images ?? [],
    resultDiffstat: result?.diffstat ?? null,
  };
}

const STATUS_RANK = new Map<string, number>(PROJECT_TASK_STATUSES.map((status, index) => [status, index]));

function taskAssignee(row: Row): ProjectTaskView["assignee"] {
  const id = row.assignee_id == null ? null : String(row.assignee_id);
  const name = row.assignee_name == null ? "" : String(row.assignee_name).trim();
  const email = row.assignee_email == null ? null : String(row.assignee_email);
  if (!id && !name && !email) return null;
  return { id, name: name || id || email || "Unassigned", email };
}

function taskSync(row: Row): ProjectTaskView["sync"] {
  if (!row.external_source) return null;
  const snapshot = parseJson(row.sync_state) as Record<string, any>;
  const local = snapshot.local as Record<string, unknown> | undefined;
  // A task is pending when its local values no longer match the snapshot that
  // was agreed with the tracker. It is a UI hint, not a second source of truth.
  const pending = Boolean(
    local &&
      (String(local.title ?? "") !== String(row.title ?? "") ||
        String(local.objective ?? "") !== String(row.objective ?? "") ||
        String(local.status ?? "") !== String(row.status ?? "") ||
        (local.assigneeId ?? null) !== (row.assignee_id ?? null)),
  );
  return {
    provider: String(row.external_source),
    lastSyncedAt: toIso(row.last_synced_at),
    pending,
    error:
      typeof snapshot.lastError === "string" && snapshot.lastError
        ? snapshot.lastError
        : typeof snapshot.lastStartError === "string" && snapshot.lastStartError
          ? snapshot.lastStartError
          : null,
  };
}

function taskExternalState(row: Row): ProjectTaskView["externalState"] {
  if (!row.external_state_id && !row.external_state_name) return null;
  return {
    id: row.external_state_id == null ? "" : String(row.external_state_id),
    name: row.external_state_name == null ? "" : String(row.external_state_name),
    type: row.external_state_type == null ? "" : String(row.external_state_type),
  };
}

/**
 * Project integrations for the tasks on screen.
 *
 * Delivery mode depends on the connection's enabled/configured/status fields,
 * so the board batches this once instead of reading per card.
 */
async function loadIntegrationsForProjects(
  db: Db,
  projectIds: string[],
): Promise<Map<string, ProjectIntegrationView[]>> {
  const byProject = new Map<string, ProjectIntegrationView[]>();
  if (projectIds.length === 0) return byProject;
  const placeholders = projectIds.map((_, index) => `$${index + 1}`).join(", ");
  const rows = await db.rows<Row>(
    `select * from project_integrations
      where project_id in (${placeholders})
      order by created_at asc`,
    projectIds,
  );
  for (const row of rows) {
    const projectId = String(row.project_id);
    const view = mapProjectIntegrationView(row, integrationDriver(String(row.provider)));
    const list = byProject.get(projectId) ?? [];
    list.push(view);
    byProject.set(projectId, list);
  }
  return byProject;
}

function mapTask(
  row: Row,
  workstreams: ProjectTaskWorkstreamView[],
  integrations: ProjectIntegrationView[] = [],
): ProjectTaskView {
  const stats = workstreams.reduce(
    (acc, ws) => ({
      filesChanged: acc.filesChanged + ws.stats.filesChanged,
      additions: acc.additions + ws.stats.additions,
      deletions: acc.deletions + ws.stats.deletions,
      commits: acc.commits + ws.stats.commits,
      testsPassed: acc.testsPassed + ws.stats.testsPassed,
      testsFailed: acc.testsFailed + ws.stats.testsFailed,
    }),
    { filesChanged: 0, additions: 0, deletions: 0, commits: 0, testsPassed: 0, testsFailed: 0 },
  );

  return {
    id: row.id,
    projectId: row.project_id,
    title: row.title,
    objective: row.objective ?? "",
    status: (STATUS_RANK.has(row.status) ? row.status : "backlog") as ProjectTaskStatus,
    sortOrder: Number(row.sort_order ?? 0),
    externalSource: row.external_source ?? null,
    externalId: row.external_id ?? null,
    externalIdentifier:
      row.external_identifier ?? parseJson(row.external_metadata)?.identifier ?? null,
    externalNumber:
      row.external_number == null
        ? Number.isFinite(parseJson(row.external_metadata)?.number)
          ? Number(parseJson(row.external_metadata).number)
          : null
        : Number(row.external_number),
    externalUrl: row.external_url ?? null,
    externalState: taskExternalState(row),
    assignee: taskAssignee(row),
    sync: taskSync(row),
    delivery: projectTaskDelivery(
      { externalSource: row.external_source ?? null },
      integrations,
    ),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
    workstreams,
    stats,
    progress: {
      total: workstreams.length,
      done: workstreams.filter((ws) => ws.status === "done").length,
      running: workstreams.filter((ws) =>
        ["queued", "in_progress", "running"].includes(ws.status),
      ).length,
      needsAction: workstreams.filter((ws) => ws.status === "needs_action").length,
    },
  };
}

/**
 * The board's projection of a task.
 *
 * The objective dwarfs everything else a card needs (megabytes across a real
 * planner), so it is dropped here and read with the task itself when opened.
 */
function mapTaskSummary(
  row: Row,
  workstreams: ProjectTaskWorkstreamView[],
  integrations: ProjectIntegrationView[] = [],
): ProjectTaskSummary {
  const { objective: _objective, ...summary } = mapTask(row, workstreams, integrations);
  return summary;
}

/** One task with everything the detail view shows. */
export async function getProjectTaskView(db: Db, id: string): Promise<ProjectTaskView | null> {
  const row = await db.one<Row>(`select * from project_tasks where id = $1`, [id]);
  if (!row) return null;
  const [workstreams, integrations] = await Promise.all([
    listWorkstreamsForProjectTasks(db, [id]),
    loadIntegrationsForProjects(db, [String(row.project_id)]),
  ]);
  const results = await loadRunResults(
    db,
    workstreams.map((ws) => ws.id),
  );
  return mapTask(
    row,
    workstreams
      .filter((ws) => ws.projectTaskId === id)
      .map((ws) => mapWorkstream(ws, results.get(ws.id))),
    integrations.get(String(row.project_id)) ?? [],
  );
}

/**
 * Every planning task the board should show, optionally scoped to projects.
 *
 * Ordering is deliberately the same on the server and in the browser: status
 * column, then explicit priority, then creation time as a stable tie-break.
 */
export async function listProjectTaskViews(db: Db, projectIds: string[] = []): Promise<ProjectTaskSummary[]> {
  const scoped = projectIds.length > 0;
  const placeholders = projectIds.map((_, index) => `$${index + 1}`).join(", ");
  const rows = await db.rows<Row>(
    `select * from project_tasks
      ${scoped ? `where project_id in (${placeholders})` : ""}
      order by created_at asc`,
    scoped ? projectIds : [],
  );
  if (rows.length === 0) return [];

  const projectIdsForKey = Array.from(new Set(rows.map((row) => String(row.project_id))));
  const [workstreams, integrations] = await Promise.all([
    listWorkstreamsForProjectTasks(
      db,
      rows.map((row) => row.id),
    ),
    loadIntegrationsForProjects(db, projectIdsForKey),
  ]);
  const results = await loadRunResults(
    db,
    workstreams.map((ws) => ws.id),
  );

  const byTask = new Map<string, ProjectTaskWorkstreamView[]>();
  for (const ws of workstreams) {
    const taskId = ws.projectTaskId;
    if (!taskId) continue;
    const list = byTask.get(taskId) ?? [];
    list.push(mapWorkstream(ws, results.get(ws.id)));
    byTask.set(taskId, list);
  }

  return rows
    .map((row) =>
      mapTaskSummary(
        row,
        byTask.get(row.id) ?? [],
        integrations.get(String(row.project_id)) ?? [],
      ),
    )
    .sort((a, b) => {
      const byStatus = (STATUS_RANK.get(a.status) ?? 0) - (STATUS_RANK.get(b.status) ?? 0);
      if (byStatus !== 0) return byStatus;
      if (a.sortOrder !== b.sortOrder) return a.sortOrder - b.sortOrder;
      return a.createdAt.localeCompare(b.createdAt);
    });
}
