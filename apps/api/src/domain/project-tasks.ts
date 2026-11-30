import type {
  DesignGate,
  DesignIntent,
  DesignOutputMode,
  DesignReviewStatus,
  DesignStage,
  ImageOutput,
  ProjectIntegrationView,
  ProjectTaskDesignBlock,
  ProjectTaskDesignLink,
  ProjectTaskDesignSpec,
  ProjectTaskDesignSpecSummary,
  ProjectTaskDesignView,
  ProjectTaskKind,
  ProjectTaskOriginNote,
  ProjectTaskStatus,
  ProjectTaskSummary,
  ProjectTaskView,
  ProjectTaskWorkerChoice,
  ProjectTaskWorkstreamView,
  VisualEvidence,
  WorkstreamView,
} from "@autopilot/contracts";
import {
  PROJECT_TASK_STATUSES,
  cleanFollowUps,
  effectiveProjectConfiguration,
  parseImageOutputs,
  parseVisualEvidence,
  projectHarnessPolicy,
  projectTaskDelivery,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { loadHarnessDefaults } from "./app-settings";
import { toIso } from "../db";
import { normalizeDesignIntent, normalizeDesignMode, ensureLegacyDesignReviewsMigrated } from "./design-tickets";
import { designSkipFromRow } from "./project-task-start";
import { discoveryViewFromRow } from "./discovery";
import { investigationFromRow } from "./repeat-report";
import { trackerDriver, trackerLabels } from "./trackers";
import { getProjectTaskOriginNote } from "./project-notes";
import { loadProjectIntegrationView } from "./project-integrations";
import { listWorkstreamsForProjectTasks } from "./views";
import {
  defaultTaskWorkerView,
  planningSettingsFrom,
  taskWorkerView,
  taskWorkerAvailability,
  type TaskWorkerAvailability,
} from "./task-worker";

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
  visualEvidence: VisualEvidence | null;
  diffstat: { files: number; additions: number; deletions: number } | null;
  followUps: string[];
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
  return {
    summary: summary || null,
    images,
    visualEvidence: parseVisualEvidence(value.visualEvidence),
    diffstat,
    followUps: cleanFollowUps(value.followUps),
  };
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
    resultVisualEvidence: result?.visualEvidence ?? null,
    resultDiffstat: result?.diffstat ?? null,
    resultFollowUps: result?.followUps ?? [],
    ci: ws.ci ?? null,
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
      where project_id in (${placeholders}) and provider not in ('jev','config')
      order by created_at asc`,
    projectIds,
  );
  for (const row of rows) {
    const projectId = String(row.project_id);
    const view = await loadProjectIntegrationView(db, row, trackerDriver(String(row.provider)));
    const list = byProject.get(projectId) ?? [];
    list.push(view);
    byProject.set(projectId, list);
  }
  return byProject;
}

interface DesignVersionRow {
  id: string;
  review_id: string;
  stage: DesignStage;
  version: number;
  status: string;
  artifact: any;
  approved_at: unknown;
  created_at: unknown;
}

interface DesignMeta {
  reviewByDesignTask: Map<string, Row>;
  reviewByFeature: Map<string, Row>;
  designTicketByFeature: Map<string, Row>;
  featureById: Map<string, Row>;
  versionsByReview: Map<string, DesignVersionRow[]>;
  gatesByReview: Map<string, Array<{ gate: DesignGate; decision: string }>>;
  specVersionById: Map<string, Row>;
}

const EMPTY_DESIGN_META = (): DesignMeta => ({
  reviewByDesignTask: new Map(),
  reviewByFeature: new Map(),
  designTicketByFeature: new Map(),
  featureById: new Map(),
  versionsByReview: new Map(),
  gatesByReview: new Map(),
  specVersionById: new Map(),
});

/**
 * Batch the design-ticket facts for a board page.
 *
 * The board already reads tasks in one query; each card still needs its linked
 * design ticket, stage/gate and pinned spec. Loading those per card would turn
 * a board refresh into N+1 queries, so they are fetched for the whole page.
 */
async function loadDesignMeta(db: Db, rows: Row[]): Promise<DesignMeta> {
  const meta = EMPTY_DESIGN_META();
  const ids = rows.map((row) => String(row.id));
  const linkedIds = rows
    .map((row) => (row.design_for_task_id == null ? null : String(row.design_for_task_id)))
    .filter((id): id is string => Boolean(id));
  const allIds = Array.from(new Set([...ids, ...linkedIds]));
  if (allIds.length === 0) return meta;

  const placeholders = allIds.map((_, index) => `$${index + 1}`).join(", ");
  const featurePlaceholders = allIds
    .map((_, index) => `$${allIds.length + index + 1}`)
    .join(", ");
  // A review is attached to a design ticket; the feature side is linked by
  // design_for_task_id. One query answers both directions.
  const reviewRows = await db.rows<Row>(
    `select r.*
       from design_reviews r
       left join project_tasks t on t.id = r.project_task_id
      where r.project_task_id in (${placeholders}) or r.design_for_task_id in (${featurePlaceholders})`,
    [...allIds, ...allIds],
  );
  const reviewIds = reviewRows.map((row) => String(row.id));
  const [designTicketRows, featureRows, versionRows, gateRows] = await Promise.all([
    db.rows<Row>(
      `select * from project_tasks where kind = 'design' and (design_for_task_id in (${placeholders}) or id in (${featurePlaceholders}))`,
      [...allIds, ...allIds],
    ),
    db.rows<Row>(`select id, title, kind from project_tasks where id in (${placeholders})`, allIds),
    reviewIds.length > 0
      ? db.rows<Row>(
          `select id, review_id, stage, version, status, artifact, approved_at, created_at
             from design_versions
            where review_id in (${reviewIds.map((_, index) => `$${index + 1}`).join(", ")})
            order by version asc`,
          reviewIds,
        )
      : Promise.resolve([] as Row[]),
    reviewIds.length > 0
      ? db.rows<Row>(
          `select review_id, gate, decision, version_id, direction_id
             from design_gate_decisions
            where review_id in (${reviewIds.map((_, index) => `$${index + 1}`).join(", ")})
            order by created_at asc`,
          reviewIds,
        )
      : Promise.resolve([] as Row[]),
  ]);

  for (const review of reviewRows) {
    if (review.project_task_id != null) {
      meta.reviewByDesignTask.set(String(review.project_task_id), review);
    }
    if (review.design_for_task_id != null) {
      meta.reviewByFeature.set(String(review.design_for_task_id), review);
    }
  }
  for (const ticket of designTicketRows) {
    if (ticket.design_for_task_id != null) {
      meta.designTicketByFeature.set(String(ticket.design_for_task_id), ticket);
    }
  }
  for (const feature of featureRows) meta.featureById.set(String(feature.id), feature);
  for (const version of versionRows) {
    const list = meta.versionsByReview.get(String(version.review_id)) ?? [];
    list.push({
      id: String(version.id),
      review_id: String(version.review_id),
      stage: String(version.stage) as DesignStage,
      version: Number(version.version ?? 1),
      status: String(version.status ?? "draft"),
      artifact: parseJson(version.artifact),
      approved_at: version.approved_at,
      created_at: version.created_at,
    });
    meta.versionsByReview.set(String(version.review_id), list);
  }
  for (const gate of gateRows) {
    const list = meta.gatesByReview.get(String(gate.review_id)) ?? [];
    list.push({ gate: String(gate.gate) as DesignGate, decision: String(gate.decision) });
    meta.gatesByReview.set(String(gate.review_id), list);
  }

  const specIds = new Set<string>();
  for (const review of reviewRows) {
    if (review.pinned_spec_version_id != null) specIds.add(String(review.pinned_spec_version_id));
  }
  for (const row of rows) {
    if (row.design_spec_version_id != null) specIds.add(String(row.design_spec_version_id));
  }
  if (specIds.size > 0) {
    const specList = [...specIds];
    const specRows = await db.rows<Row>(
      `select id, review_id, stage, version, artifact, mode, approved_at, created_at
         from design_versions
        where id in (${specList.map((_, index) => `$${index + 1}`).join(", ")})`,
      specList,
    );
    for (const spec of specRows) meta.specVersionById.set(String(spec.id), spec);
  }
  return meta;
}

function latestDesignVersion(
  meta: DesignMeta,
  reviewId: string,
  stage: DesignStage,
): DesignVersionRow | null {
  return (
    (meta.versionsByReview.get(reviewId) ?? [])
      .filter((version) => version.stage === stage)
      .sort((a, b) => b.version - a.version)[0] ?? null
  );
}

function approvedDesignGate(meta: DesignMeta, reviewId: string, gate: DesignGate): boolean {
  return (meta.gatesByReview.get(reviewId) ?? []).some(
    (decision) => decision.gate === gate && decision.decision === "approved",
  );
}

/** Same gate ordering as the API engine, read from the batched rows. */
function designAwaitingGate(meta: DesignMeta, review: Row): DesignGate | null {
  if (String(review.status) === "handed_off") return null;
  const reviewId = String(review.id);
  const g1 = approvedDesignGate(meta, reviewId, "g1");
  const g2 = approvedDesignGate(meta, reviewId, "g2");
  const g3 = approvedDesignGate(meta, reviewId, "g3");
  if (!g1) return latestDesignVersion(meta, reviewId, "brief") ? "g1" : null;
  if (!latestDesignVersion(meta, reviewId, "critique")) return null;
  if (!latestDesignVersion(meta, reviewId, "directions")) return null;
  if (!g2) return "g2";
  if (!latestDesignVersion(meta, reviewId, "spec")) return null;
  if (!g3) return "g3";
  return null;
}

function designViewFromReview(
  meta: DesignMeta,
  review: Row,
  designTicket: Row | null,
): ProjectTaskDesignView {
  const reviewId = String(review.id);
  const featureId =
    review.design_for_task_id != null
      ? String(review.design_for_task_id)
      : designTicket?.design_for_task_id != null
        ? String(designTicket.design_for_task_id)
        : null;
  const feature = featureId ? meta.featureById.get(featureId) : null;
  return {
    reviewId,
    intent: normalizeDesignIntent(review.intent),
    mode: normalizeDesignMode(review.mode),
    packId: review.pack_id == null ? null : String(review.pack_id),
    stage: String(review.stage) as DesignStage,
    awaitingGate: designAwaitingGate(meta, review),
    status: String(review.status) as DesignReviewStatus,
    pinnedSpecVersionId:
      review.pinned_spec_version_id == null ? null : String(review.pinned_spec_version_id),
    featureTaskId: featureId,
    featureTaskTitle: feature ? String(feature.title) : null,
  };
}

function designTicketLink(
  meta: DesignMeta,
  ticket: Row | null,
): ProjectTaskDesignLink | null {
  if (!ticket) return null;
  const review = meta.reviewByDesignTask.get(String(ticket.id)) ?? null;
  return {
    id: String(ticket.id),
    title: String(ticket.title),
    status: String(ticket.status) as ProjectTaskStatus,
    stage: review ? (String(review.stage) as DesignStage) : null,
    awaitingGate: review ? designAwaitingGate(meta, review) : null,
    intent: review ? normalizeDesignIntent(review.intent) : null,
    mode: review ? normalizeDesignMode(review.mode) : null,
  };
}

/**
 * A design is approved once its review reaches approval/handoff or pins a spec.
 *
 * The check is on the review, not on the feature's attached spec: an approved
 * design must show its feature unblocked even before the spec write lands. No
 * approval state is stored on the feature, so there is nothing to keep in sync.
 */
function designApproved(review: Row | null): boolean {
  if (!review) return false;
  const status = String(review.status ?? "in_progress");
  return status === "approved" || status === "handed_off" || review.pinned_spec_version_id != null;
}

/**
 * Derive the board's blocked-by-design state from the #82 design link.
 *
 * Only a feature with an existing design ticket can be blocked. Cancelling the
 * design ticket is the explicit way to say it no longer gates the feature, so a
 * cancelled design stops blocking without inventing another flag.
 */
function designBlockFor(
  meta: DesignMeta,
  feature: Row,
  ticket: Row | null,
  review: Row | null,
): ProjectTaskDesignBlock | null {
  if (!ticket) return null;
  if (String(feature.kind ?? "feature") === "design") return null;
  if (String(ticket.status) === "cancelled") return null;
  if (designApproved(review)) return null;
  // A skip lifts the block but is not an approval: designApproved is untouched.
  if (designSkipFromRow(feature)) return null;
  return {
    designTaskId: String(ticket.id),
    designTaskTitle: String(ticket.title),
    stage: review ? (String(review.stage) as DesignStage) : null,
    awaitingGate: review ? designAwaitingGate(meta, review) : null,
  };
}

function designSpecView(
  meta: DesignMeta,
  row: Row,
  featureReview: Row | null,
): ProjectTaskDesignSpec | null {
  const versionId =
    row.design_spec_version_id != null
      ? String(row.design_spec_version_id)
      : featureReview?.pinned_spec_version_id != null
        ? String(featureReview.pinned_spec_version_id)
        : null;
  if (!versionId) return null;
  const version = meta.specVersionById.get(versionId);
  if (!version) return null;
  const artifact = parseJson(version.artifact) as Record<string, any>;
  return {
    reviewId: String(version.review_id ?? featureReview?.id ?? row.design_spec_review_id ?? ""),
    versionId,
    version: Number(version.version ?? 1),
    title: String(artifact.title ?? "Design spec"),
    mode: normalizeDesignMode(version.mode),
    body: String(artifact.body ?? ""),
    directionId:
      artifact.meta && typeof artifact.meta.directionId === "string" ? artifact.meta.directionId : null,
    attachedAt:
      toIso(version.approved_at) ?? toIso(version.created_at) ?? new Date().toISOString(),
  };
}


function mapTask(
  row: Row,
  workstreams: ProjectTaskWorkstreamView[],
  integrations: ProjectIntegrationView[] = [],
  designMeta: DesignMeta = EMPTY_DESIGN_META(),
  originNote: ProjectTaskOriginNote | null = null,
  worker: ProjectTaskWorkerChoice = defaultTaskWorkerView(),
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

  const designReview = designMeta.reviewByDesignTask.get(String(row.id)) ?? null;
  const featureReview = designMeta.reviewByFeature.get(String(row.id)) ?? null;
  const designTicket = designMeta.designTicketByFeature.get(String(row.id)) ?? null;
  const feature = row.design_for_task_id ? designMeta.featureById.get(String(row.design_for_task_id)) : null;

  return {
    id: row.id,
    projectId: row.project_id,
    title: row.title,
    objective: row.objective ?? "",
    status: (STATUS_RANK.has(row.status) ? row.status : "backlog") as ProjectTaskStatus,
    sortOrder: Number(row.sort_order ?? 0),
    kind: (String(row.kind ?? "feature") === "design" ? "design" : "feature") as ProjectTaskKind,
    needsDesign: row.needs_design === true,
    applicationId: row.application_id == null ? null : String(row.application_id),
    designForTaskId: row.design_for_task_id == null ? null : String(row.design_for_task_id),
    designForTaskTitle: feature ? String(feature.title) : null,
    designTicket: designTicketLink(designMeta, designTicket),
    designBlock: designBlockFor(designMeta, row, designTicket, featureReview),
    designSkip: String(row.kind ?? "feature") === "design" ? null : designSkipFromRow(row),
    discovery: discoveryViewFromRow(row),
    investigation: investigationFromRow(row),
    // Display state only. A local ticket can never be ignored, so a stray flag
    // on one is not surfaced and the board keeps it visible.
    ignored: Boolean(row.external_source) && row.ignored_at != null,
    design: designReview
      ? designViewFromReview(designMeta, designReview, row.kind === "design" ? row : null)
      : null,
    designSpec: designSpecView(designMeta, row, featureReview),
    worker,
    originNote,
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
      trackerLabels(),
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
  designMeta: DesignMeta = EMPTY_DESIGN_META(),
  worker?: ProjectTaskWorkerChoice,
): ProjectTaskSummary {
  const { objective: _objective, designSpec, originNote: _originNote, ...summary } = mapTask(
    row,
    workstreams,
    integrations,
    designMeta,
    null,
    worker,
  );
  const { body: _body, ...designSpecSummary } = designSpec ?? {};
  return {
    ...summary,
    designSpecSummary: designSpec ? (designSpecSummary as ProjectTaskDesignSpecSummary) : null,
  };
}

interface WorkerContexts {
  fleet: TaskWorkerAvailability;
  byProject: Map<string, { settings: ReturnType<typeof planningSettingsFrom>; policy: ReturnType<typeof projectHarnessPolicy> }>;
}

/**
 * The project worker settings and harness policy for each ticket page, plus
 * the one fleet/account snapshot the choices are checked against.
 */
async function loadWorkerContexts(db: Db, projectIds: string[]): Promise<WorkerContexts> {
  const ids = Array.from(new Set(projectIds));
  const [projects, fleet] = await Promise.all([
    ids.length
      ? db.rows<Row>(
          `select id, configuration from projects where id in (${ids.map((_, index) => `$${index + 1}`).join(", ")})`,
          ids,
        )
      : Promise.resolve([] as Row[]),
    taskWorkerAvailability(db),
  ]);
  const byProject = new Map<string, { settings: ReturnType<typeof planningSettingsFrom>; policy: ReturnType<typeof projectHarnessPolicy> }>();
  const defaults = projects.length ? await loadHarnessDefaults(db) : {};
  for (const project of projects) {
    byProject.set(String(project.id), {
      settings: planningSettingsFrom(project.configuration),
      // The policy in effect: a harness disabled in the global defaults is disabled here too.
      policy: projectHarnessPolicy(effectiveProjectConfiguration(defaults, project.configuration).configuration),
    });
  }
  return { fleet, byProject };
}

function workerFor(row: Row, contexts: WorkerContexts): ProjectTaskWorkerChoice {
  const project = contexts.byProject.get(String(row.project_id));
  if (!project) return defaultTaskWorkerView();
  return taskWorkerView(row, project.settings, project.policy, contexts.fleet);
}

/** One task with everything the detail view shows. */
export async function getProjectTaskView(db: Db, id: string): Promise<ProjectTaskView | null> {
  await ensureLegacyDesignReviewsMigrated(db);
  const row = await db.one<Row>(`select * from project_tasks where id = $1`, [id]);
  if (!row) return null;
  const [workstreams, integrations, designMeta, originNote, workerContexts] = await Promise.all([
    listWorkstreamsForProjectTasks(db, [id]),
    loadIntegrationsForProjects(db, [String(row.project_id)]),
    loadDesignMeta(db, [row]),
    getProjectTaskOriginNote(db, id, String(row.project_id)),
    loadWorkerContexts(db, [String(row.project_id)]),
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
    designMeta,
    originNote,
    workerFor(row, workerContexts),
  );
}

/**
 * Every planning task the board should show, optionally scoped to projects.
 *
 * Ordering is deliberately the same on the server and in the browser: status
 * column, then explicit priority, then creation time as a stable tie-break.
 */
/**
 * A project's ticket by internal id or tracker identifier (e.g. COR-12). An
 * agent sees both on every ticket and may use either; the internal id wins.
 */
export function findProjectTaskRow(db: Db, projectId: string, idOrIdentifier: string): Promise<Row | null> {
  return db.one<Row>(
    `select * from project_tasks where project_id=$2 and (id=$1 or upper(external_identifier)=upper($1))
      order by (id=$1) desc limit 1`,
    [idOrIdentifier.trim(), projectId],
  );
}

/** Tickets one search returns; `total` says how many matched in all. */
export const TICKET_SEARCH_LIMIT = 20;
/** Words of a query that are matched; the rest of a pasted paragraph is ignored. */
const TICKET_SEARCH_MAX_TERMS = 8;
/** Characters of a ticket's body shown around the first matching word. */
const TICKET_SEARCH_EXCERPT = 160;

/** The searchable text of a ticket, by the name a result reports it matched on. */
const TICKET_SEARCH_FIELDS = {
  id: `t.id`,
  externalIdentifier: `coalesce(t.external_identifier, t.external_metadata->>'identifier', '')`,
  title: `t.title`,
  body: `t.objective`,
  labels: `coalesce(t.external_metadata->'labels', '[]'::jsonb)::text`,
} as const;
type TicketSearchField = keyof typeof TICKET_SEARCH_FIELDS;

export type TicketSearchMatch = {
  id: string;
  title: string;
  status: string;
  kind: string;
  externalIdentifier: string | null;
  externalUrl: string | null;
  labels: string[];
  matched: TicketSearchField[];
  excerpt?: string;
};

const likePattern = (term: string) => `%${term.replace(/[\\%_]/g, (c) => `\\${c}`)}%`;

function bodyExcerpt(body: string, terms: string[]): string | undefined {
  const lower = body.toLowerCase();
  const at = Math.min(...terms.map((term) => lower.indexOf(term)).filter((index) => index >= 0));
  if (!Number.isFinite(at)) return undefined;
  const start = Math.max(0, at - TICKET_SEARCH_EXCERPT / 4);
  const text = body.slice(start, start + TICKET_SEARCH_EXCERPT).replace(/\s+/g, " ").trim();
  return `${start > 0 ? "…" : ""}${text}${start + TICKET_SEARCH_EXCERPT < body.length ? "…" : ""}`;
}

/**
 * Search a project's tickets, open and settled, by internal id, tracker
 * identifier (e.g. COR-12), title, body and tracker labels. Every word of the
 * query must appear in one of those fields, case-insensitively. An exact id or
 * identifier ranks first, then open tickets, then title matches, then the most
 * recently changed.
 */
export async function searchProjectTasks(
  db: Db,
  projectId: string,
  query: string,
  limit = TICKET_SEARCH_LIMIT,
): Promise<{ query: string; total: number; tickets: TicketSearchMatch[] }> {
  const whole = query.trim();
  const terms = Array.from(new Set(whole.toLowerCase().split(/\s+/).filter(Boolean))).slice(0, TICKET_SEARCH_MAX_TERMS);
  if (terms.length === 0) return { query: whole, total: 0, tickets: [] };
  const fields = Object.values(TICKET_SEARCH_FIELDS);
  const params: unknown[] = [projectId, whole, likePattern(whole), limit];
  const conditions = terms.map((term) => {
    params.push(likePattern(term));
    return `(${fields.map((field) => `${field} ilike $${params.length}`).join(" or ")})`;
  });
  const rows = await db.rows<Row>(
    `select t.*, count(*) over() as search_total from project_tasks t
      where t.project_id = $1 and ${conditions.join(" and ")}
      order by (upper(t.id) = upper($2) or upper(${TICKET_SEARCH_FIELDS.externalIdentifier}) = upper($2)) desc,
               (t.status not in ('done', 'cancelled')) desc,
               (t.title ilike $3) desc,
               t.updated_at desc, t.id
      limit $4`,
    params,
  );
  const tickets = rows.map((row): TicketSearchMatch => {
    const metadata = parseJson(row.external_metadata) ?? {};
    const labels = Array.isArray(metadata.labels) ? metadata.labels.filter((label: unknown) => typeof label === "string") : [];
    const values: Record<TicketSearchField, string> = {
      id: String(row.id),
      externalIdentifier: String(row.external_identifier ?? metadata.identifier ?? ""),
      title: String(row.title ?? ""),
      body: String(row.objective ?? ""),
      labels: labels.join(" "),
    };
    const matched = (Object.keys(values) as TicketSearchField[]).filter((field) =>
      terms.some((term) => values[field].toLowerCase().includes(term)),
    );
    const excerpt = matched.includes("body") ? bodyExcerpt(values.body, terms) : undefined;
    return {
      id: values.id,
      title: values.title,
      status: String(row.status),
      kind: String(row.kind ?? "feature"),
      externalIdentifier: values.externalIdentifier || null,
      externalUrl: row.external_url ?? null,
      labels,
      matched,
      ...(excerpt ? { excerpt } : {}),
    };
  });
  return { query: whole, total: Number(rows[0]?.search_total ?? 0), tickets };
}

/**
 * A column's order after a move: the order the client sent, kept for the
 * cards it knew about, with the column as it is now merged in. A submitted
 * card that has left the column is dropped; a card that entered it since the
 * client's read keeps its place right after the card it followed, so a stale
 * board never refuses a move and never drags another card across columns.
 */
export function mergeColumnOrder(current: string[], submitted: string[], movingId: string): string[] {
  const column = new Set([...current, movingId]);
  const merged = submitted.filter((id, index) => column.has(id) && submitted.indexOf(id) === index);
  if (!merged.includes(movingId)) merged.push(movingId);
  let anchor = -1;
  for (const id of current) {
    if (id === movingId) continue;
    const at = merged.indexOf(id);
    if (at >= 0) {
      anchor = at;
      continue;
    }
    anchor += 1;
    merged.splice(anchor, 0, id);
  }
  return merged;
}

export async function listProjectTaskViews(db: Db, projectIds: string[] = []): Promise<ProjectTaskSummary[]> {
  await ensureLegacyDesignReviewsMigrated(db);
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
  const [workstreams, integrations, designMeta, workerContexts] = await Promise.all([
    listWorkstreamsForProjectTasks(
      db,
      rows.map((row) => row.id),
    ),
    loadIntegrationsForProjects(db, projectIdsForKey),
    loadDesignMeta(db, rows),
    loadWorkerContexts(db, projectIdsForKey),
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
        designMeta,
        workerFor(row, workerContexts),
      ),
    )
    .sort((a, b) => {
      const byStatus = (STATUS_RANK.get(a.status) ?? 0) - (STATUS_RANK.get(b.status) ?? 0);
      if (byStatus !== 0) return byStatus;
      if (a.sortOrder !== b.sortOrder) return a.sortOrder - b.sortOrder;
      return a.createdAt.localeCompare(b.createdAt);
    });
}
