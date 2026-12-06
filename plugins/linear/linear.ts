import { unchangedLocalGuard, type TrackerDriver } from "../../apps/plugin-host/src/domain/trackers";
import type { ProjectTaskStatus } from "@autopilot/contracts";
import type { Db } from "../../apps/plugin-host/src/db";
import { newId } from "../../apps/plugin-host/src/domain/ids";
import {
  downloadTicketImages,
  ticketImageReferences,
  type TicketImage,
  type TicketImageFetch,
} from "../../apps/plugin-host/src/domain/ticket-images";
import {
  parseJson,
  publishIntegrationViews,
  type ProjectIntegrationDriver,
} from "../../apps/plugin-host/src/domain/project-integrations";

type Row = Record<string, any>;

/**
 * Linear is configured per project.
 *
 * The config is intentionally serializable JSON: it is stored on the project's
 * integration row, so two projects can point at different teams and one can be
 * disabled without touching the other. `apiKey` may come from the environment
 * instead, which keeps a shared token out of the database.
 */
export interface LinearConfig {
  apiKey: string;
  teamId: string;
  teamKey: string | null;
  /** Linear user id used when this install claims a ticket. */
  assigneeId: string | null;
  /** Pull issues that exist in Linear into the project board. */
  importIssues: boolean;
  /** Create Linear issues for local planning tasks that have no ticket. */
  exportTasks: boolean;
  /** Start an agent when a card is moved to In Progress here. */
  autoStart: boolean;
  /** Linear workflow state id to use for each board column. */
  stateMap: Partial<Record<ProjectTaskStatus, string>>;
  /** Explicit provider state id -> board column overrides. */
  statusMap: Record<string, ProjectTaskStatus>;
  /**
   * When both sides changed since the last pass, local is the default winner:
   * the person moving the card in the planner is the strongest signal.
   */
  conflictPolicy: "local" | "remote";
}

export const LINEAR_API_URL = "https://api.linear.app/graphql";

const BOARD_STATUSES: ProjectTaskStatus[] = ["backlog", "planned", "in_progress", "in_review", "done", "cancelled"];

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function bool(value: unknown, fallback: boolean): boolean {
  return typeof value === "boolean" ? value : fallback;
}

function text(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

export function parseLinearConfig(
  value: unknown,
  env: NodeJS.ProcessEnv = process.env,
): LinearConfig {
  const raw = asRecord(typeof value === "string" ? parseJson(value) : value);
  const stateMap: Partial<Record<ProjectTaskStatus, string>> = {};
  for (const [key, id] of Object.entries(asRecord(raw.stateMap))) {
    if (BOARD_STATUSES.includes(key as ProjectTaskStatus) && typeof id === "string" && id.trim()) {
      stateMap[key as ProjectTaskStatus] = id.trim();
    }
  }
  const statusMap: Record<string, ProjectTaskStatus> = {};
  for (const [stateId, status] of Object.entries(asRecord(raw.statusMap))) {
    if (BOARD_STATUSES.includes(status as ProjectTaskStatus)) {
      statusMap[stateId] = status as ProjectTaskStatus;
    }
  }
  return {
    apiKey: text(raw.apiKey) || text(env.LINEAR_API_KEY),
    teamId: text(raw.teamId),
    teamKey: text(raw.teamKey) || null,
    assigneeId: text(raw.assigneeId) || null,
    importIssues: bool(raw.importIssues, true),
    exportTasks: bool(raw.exportTasks, true),
    autoStart: bool(raw.autoStart, true),
    stateMap,
    statusMap,
    conflictPolicy: raw.conflictPolicy === "remote" ? "remote" : "local",
  };
}

/** The project's first enabled Linear connection: the one that owns its tickets. */
async function linearIntegrationForProject(db: Db, projectId: string): Promise<Row | null> {
  return db.one<Row>(
    `select * from project_integrations
      where project_id = $1 and provider = 'linear' and enabled = true
      order by created_at asc limit 1`,
    [projectId],
  );
}

/** The project's Linear connection settings, with the key it was given (or the environment's); null when it has none. */
export async function linearConfigForProject(
  db: Db,
  projectId: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<LinearConfig | null> {
  const integration = await linearIntegrationForProject(db, projectId);
  if (!integration) return null;
  const config = parseLinearConfig(integration.config ?? {}, env);
  return config.apiKey ? config : null;
}

/** Linear's file host: uploads there need the API key; the key goes nowhere else. */
export function linearImageRequest(rawUrl: string, apiKey: string): { url: string; headers: Record<string, string> } | null {
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" || url.host !== "uploads.linear.app") return null;
  return { url: url.href, headers: apiKey ? { authorization: apiKey } : {} };
}

/** The images a ticket's description embeds, downloaded with the project's Linear key. */
export async function linearTicketImages(
  db: Db,
  task: Row,
  markdown: string,
  options: { fetchImpl?: TicketImageFetch; env?: NodeJS.ProcessEnv } = {},
): Promise<TicketImage[]> {
  if (!ticketImageReferences(markdown).length) return [];
  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as unknown as TicketImageFetch | undefined);
  if (!fetchImpl) return [];
  const integration = await linearIntegrationForProject(db, String(task.project_id));
  const config = parseLinearConfig(integration?.config ?? {}, options.env);
  if (!config.apiKey) return [];
  return downloadTicketImages(markdown, fetchImpl, (url) => linearImageRequest(url, config.apiKey));
}

export const linearIntegrationDriver: TrackerDriver<LinearConfig> = {
  provider: "linear",
  label: "Linear",
  ticketNoun: "The Linear ticket",
  governsLocalCards: true,
  autoStart: (config) => config.autoStart !== false,
  syncProject: (db, projectId, options) => syncLinearProject(db, projectId, options),
  syncAll: (db, options) => syncAllLinearIntegrations(db, options),
  claim: (db, taskId, options) => claimLinearTask(db, taskId, options),
  ticketImages: (db, task, markdown, options) => linearTicketImages(db, task, markdown, options),
  ticket(task) {
    if (String(task?.external_source ?? "") !== "linear") return null;
    const identifier = typeof task?.external_identifier === "string" ? task.external_identifier.trim() : "";
    if (!identifier) return null;
    const url = typeof task?.external_url === "string" && task.external_url.trim() ? task.external_url.trim() : null;
    return {
      provider: "linear",
      reference: identifier,
      key: identifier,
      url,
      repository: null,
      closes: `Fixes ${identifier}`,
      partOf: `Refs ${identifier}`,
    };
  },
  parseConfig: parseLinearConfig,
  configured: (config) => Boolean(config.apiKey && (config.teamId || config.teamKey)),
  publicConfig: (config) => ({
    hasApiKey: Boolean(config.apiKey),
    teamId: config.teamId,
    teamKey: config.teamKey,
    assigneeId: config.assigneeId,
    importIssues: config.importIssues,
    exportTasks: config.exportTasks,
    autoStart: config.autoStart,
    stateMap: config.stateMap,
    statusMap: config.statusMap,
    conflictPolicy: config.conflictPolicy,
  }),
};

/* ------------------------------------------------------------------ */
/* Linear transport                                                    */
/* ------------------------------------------------------------------ */

/** Narrow fetch shape so the API package does not need DOM types in tests. */
export type FetchLike = (
  input: string,
  init?: { method?: string; headers?: Record<string, string>; body?: string },
) => Promise<{
  ok: boolean;
  status: number;
  json(): Promise<any>;
  text?(): Promise<string>;
}>;

export interface LinearWorkflowState {
  id: string;
  name: string;
  type: string;
}

export interface LinearUser {
  id: string;
  name: string;
  email: string | null;
}

export interface LinearIssue {
  id: string;
  identifier: string;
  number: number;
  title: string;
  description: string | null;
  url: string;
  updatedAt: string;
  priority: number | null;
  state: LinearWorkflowState | null;
  assignee: LinearUser | null;
  team: { id: string; key: string | null; name: string | null } | null;
}

export interface LinearClient {
  query<T>(query: string, variables?: Record<string, unknown>): Promise<T>;
  viewer(): Promise<LinearUser>;
  workflowStates(teamId: string): Promise<LinearWorkflowState[]>;
  issues(teamId: string, options?: { max?: number }): Promise<LinearIssue[]>;
  updateIssue(
    issueId: string,
    input: {
      title?: string;
      description?: string | null;
      stateId?: string | null;
      assigneeId?: string | null;
      teamId?: string;
    },
  ): Promise<LinearIssue>;
  createIssue(input: {
    teamId: string;
    title: string;
    description?: string | null;
    stateId?: string | null;
    assigneeId?: string | null;
  }): Promise<LinearIssue>;
}

const ISSUE_FIELDS = /* graphql */ `
  id
  identifier
  number
  title
  description
  url
  updatedAt
  priority
  state { id name type }
  assignee { id name email }
  team { id key name }
`;

function firstError(payload: any): string | null {
  const errors = payload?.errors;
  if (!Array.isArray(errors) || errors.length === 0) return null;
  return errors
    .map((error: any) => (typeof error?.message === "string" ? error.message : JSON.stringify(error)))
    .join("; ");
}

function mapLinearIssue(node: any): LinearIssue {
  const state = node?.state;
  const assignee = node?.assignee;
  const team = node?.team;
  return {
    id: String(node?.id ?? ""),
    identifier: String(node?.identifier ?? ""),
    number: Number(node?.number ?? 0),
    title: String(node?.title ?? ""),
    description: typeof node?.description === "string" ? node.description : null,
    url: String(node?.url ?? ""),
    updatedAt: String(node?.updatedAt ?? ""),
    priority: typeof node?.priority === "number" ? node.priority : null,
    state: state
      ? { id: String(state.id ?? ""), name: String(state.name ?? ""), type: String(state.type ?? "") }
      : null,
    assignee: assignee
      ? {
          id: String(assignee.id ?? ""),
          name: String(assignee.name ?? ""),
          email: typeof assignee.email === "string" ? assignee.email : null,
        }
      : null,
    team: team ? { id: String(team.id ?? ""), key: team.key ?? null, name: team.name ?? null } : null,
  };
}

export function createLinearClient(config: LinearConfig, fetchImpl: FetchLike): LinearClient {
  if (!config.apiKey) throw new Error("A Linear API key is required");

  const query = async <T>(document: string, variables: Record<string, unknown> = {}): Promise<T> => {
    let response;
    try {
      response = await fetchImpl(LINEAR_API_URL, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          // Linear personal API keys are sent raw; OAuth tokens use Bearer.
          authorization: config.apiKey,
        },
        body: JSON.stringify({ query: document, variables }),
      });
    } catch (err) {
      throw new Error(
        `Could not reach Linear: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
    const payload = await response.json().catch(() => ({}));
    if (!response.ok) {
      const detail = firstError(payload) ?? `HTTP ${response.status}`;
      throw new Error(`Linear rejected the request: ${detail}`);
    }
    const error = firstError(payload);
    if (error) throw new Error(`Linear rejected the request: ${error}`);
    return payload.data as T;
  };

  return {
    query,
    async viewer() {
      const data = await query<{ viewer: any }>(
        /* graphql */ `query Viewer { viewer { id name email } }`,
      );
      const viewer = data?.viewer;
      if (!viewer?.id) throw new Error("Linear did not return the authenticated user");
      return {
        id: String(viewer.id),
        name: String(viewer.name ?? ""),
        email: typeof viewer.email === "string" ? viewer.email : null,
      };
    },
    async workflowStates(teamId) {
      const data = await query<{ team: { states: { nodes: any[] } } | null }>(
        /* graphql */ `query TeamStates($teamId: String!) {
          team(id: $teamId) { id states { nodes { id name type } } }
        }`,
        { teamId },
      );
      const nodes = data?.team?.states?.nodes ?? [];
      return nodes.map((state: any) => ({
        id: String(state.id ?? ""),
        name: String(state.name ?? ""),
        type: String(state.type ?? ""),
      }));
    },
    async issues(teamId, options = {}) {
      // Linear paginates with an opaque cursor. There is no documented cap on
      // the total number of issues for a team, so default to every page. A
      // caller can still pass a finite max when it deliberately wants a slice.
      const requestedMax =
        typeof options.max === "number" && Number.isFinite(options.max)
          ? Math.max(1, Math.floor(options.max))
          : Number.POSITIVE_INFINITY;
      const issues: LinearIssue[] = [];
      let after: string | null = null;
      // Linear accepts at most 250 per page; 100 keeps individual responses
      // small without multiplying round trips unnecessarily.
      const pageSize = Math.min(100, requestedMax);
      for (;;) {
        const data: any = await query(
          /* graphql */ `query TeamIssues($teamId: ID!, $after: String, $first: Int!) {
            issues(
              first: $first
              after: $after
              filter: { team: { id: { eq: $teamId } } }
              orderBy: updatedAt
            ) {
              nodes { ${ISSUE_FIELDS} }
              pageInfo { hasNextPage endCursor }
            }
          }`,
          { teamId, after, first: pageSize },
        );
        const nodes = data?.issues?.nodes ?? [];
        for (const node of nodes) issues.push(mapLinearIssue(node));
        if (issues.length >= requestedMax) break;
        if (!data?.issues?.pageInfo?.hasNextPage) break;
        const cursor = data.issues.pageInfo.endCursor;
        if (!cursor || cursor === after) break;
        after = String(cursor);
      }
      return Number.isFinite(requestedMax) ? issues.slice(0, requestedMax) : issues;
    },
    async updateIssue(issueId, input) {
      const data = await query<{ issueUpdate: { success: boolean; issue: any } }>(
        /* graphql */ `mutation IssueUpdate($id: String!, $input: IssueUpdateInput!) {
          issueUpdate(id: $id, input: $input) { success issue { ${ISSUE_FIELDS} } }
        }`,
        { id: issueId, input },
      );
      if (!data?.issueUpdate?.success || !data.issueUpdate.issue) {
        throw new Error("Linear did not update the issue");
      }
      return mapLinearIssue(data.issueUpdate.issue);
    },
    async createIssue(input) {
      const data = await query<{ issueCreate: { success: boolean; issue: any } }>(
        /* graphql */ `mutation IssueCreate($input: IssueCreateInput!) {
          issueCreate(input: $input) { success issue { ${ISSUE_FIELDS} } }
        }`,
        {
          input: {
            teamId: input.teamId,
            title: input.title,
            ...(input.description == null ? {} : { description: input.description }),
            ...(input.stateId == null ? {} : { stateId: input.stateId }),
            ...(input.assigneeId == null ? {} : { assigneeId: input.assigneeId }),
          },
        },
      );
      if (!data?.issueCreate?.success || !data.issueCreate.issue) {
        throw new Error("Linear did not create the issue");
      }
      return mapLinearIssue(data.issueCreate.issue);
    },
  };
}

/* ------------------------------------------------------------------ */
/* Status mapping (pure)                                               */
/* ------------------------------------------------------------------ */

/**
 * Map a Linear workflow state to a board column.
 *
 * Linear state types are the stable part; names are user-editable. An explicit
 * `statusMap` entry wins, which is how a team with custom "In Review" states
 * can still land in the right column.
 */
export function statusForLinearState(
  state: LinearWorkflowState | null | undefined,
  config?: Pick<LinearConfig, "statusMap">,
): ProjectTaskStatus {
  if (!state) return "backlog";
  const explicit = config?.statusMap?.[state.id];
  if (explicit) return explicit;
  const name = state.name.toLowerCase();
  switch (state.type.toLowerCase()) {
    case "completed":
      return "done";
    case "canceled":
      return "cancelled";
    case "started":
      return /review|qa|test/.test(name) ? "in_review" : "in_progress";
    case "unstarted":
      return "planned";
    case "backlog":
    case "triage":
      return "backlog";
    default:
      return "backlog";
  }
}

/**
 * Pick the provider state for a board column.
 *
 * An explicit mapping is authoritative. Without one we choose by state type,
 * and never invent a state: if the team has no completed state, "done" has no
 * remote equivalent and is left unchanged.
 */
export function linearStateForStatus(
  status: ProjectTaskStatus,
  states: LinearWorkflowState[],
  config?: Pick<LinearConfig, "stateMap">,
): LinearWorkflowState | null {
  const explicit = config?.stateMap?.[status];
  if (explicit) return states.find((state) => state.id === explicit) ?? null;
  const byName = (pattern: RegExp) => states.find((state) => pattern.test(state.name.toLowerCase()));
  switch (status) {
    case "backlog":
      return (
        states.find((state) => state.type === "backlog") ??
        states.find((state) => state.type === "triage") ??
        states.find((state) => state.type === "unstarted") ??
        null
      );
    case "planned":
      return states.find((state) => state.type === "unstarted") ?? null;
    case "in_progress":
      return states.find((state) => state.type === "started" && !/review|qa/.test(state.name.toLowerCase())) ??
        states.find((state) => state.type === "started") ??
        null;
    case "in_review":
      return (
        byName(/review|qa/) ??
        states.find((state) => state.type === "started") ??
        null
      );
    case "cancelled":
      return states.find((state) => state.type === "canceled") ?? null;
    case "done":
      return states.find((state) => state.type === "completed") ?? null;
    default:
      return null;
  }
}

/* ------------------------------------------------------------------ */
/* Sync engine                                                         */
/* ------------------------------------------------------------------ */

interface LocalTask {
  id: string;
  title: string;
  objective: string;
  status: ProjectTaskStatus;
  assignee_id: string | null;
  assignee_name: string | null;
  assignee_email: string | null;
  external_id: string | null;
  external_identifier: string | null;
  sync_state: unknown;
  external_metadata: unknown;
}

interface SyncSnapshot {
  local?: {
    title: string;
    objective: string;
    status: ProjectTaskStatus;
    assigneeId: string | null;
  };
  remote?: {
    title: string;
    description: string;
    stateId: string | null;
    assigneeId: string | null;
    updatedAt: string;
  };
  provider?: string;
  lastOrigin?: "local" | "linear";
  lastError?: string | null;
  lastStartError?: string | null;
}

export interface LinearSyncSummary {
  integrationId: string;
  projectId: string;
  provider: "linear";
  imported: number;
  updatedFromRemote: number;
  pushedToRemote: number;
  createdInRemote: number;
  claimed: number;
  unchanged: number;
  conflicts: number;
  errors: string[];
  started: number;
}

function emptySummary(integrationId: string, projectId: string): LinearSyncSummary {
  return {
    integrationId,
    projectId,
    provider: "linear",
    imported: 0,
    updatedFromRemote: 0,
    pushedToRemote: 0,
    createdInRemote: 0,
    claimed: 0,
    unchanged: 0,
    conflicts: 0,
    errors: [],
    started: 0,
  };
}

function summarize(summary: LinearSyncSummary): Record<string, number> {
  return {
    imported: summary.imported,
    updatedFromRemote: summary.updatedFromRemote,
    pushedToRemote: summary.pushedToRemote,
    createdInRemote: summary.createdInRemote,
    unchanged: summary.unchanged,
    conflicts: summary.conflicts,
    errors: summary.errors.length,
  };
}

function snapshotOf(task: LocalTask): SyncSnapshot {
  return parseJson(task.sync_state) as SyncSnapshot;
}

function localValues(task: LocalTask): NonNullable<SyncSnapshot["local"]> {
  return {
    title: String(task.title ?? ""),
    objective: String(task.objective ?? ""),
    status: task.status,
    assigneeId: task.assignee_id ?? null,
  };
}

function remoteValues(issue: LinearIssue): NonNullable<SyncSnapshot["remote"]> {
  return {
    title: issue.title,
    description: issue.description ?? "",
    stateId: issue.state?.id ?? null,
    assigneeId: issue.assignee?.id ?? null,
    updatedAt: issue.updatedAt,
  };
}

function sameLocal(a: SyncSnapshot["local"], b: SyncSnapshot["local"]): boolean {
  if (!a || !b) return false;
  return (
    a.title === b.title &&
    a.objective === b.objective &&
    a.status === b.status &&
    (a.assigneeId ?? null) === (b.assigneeId ?? null)
  );
}

function sameRemote(a: SyncSnapshot["remote"], b: SyncSnapshot["remote"]): boolean {
  if (!a || !b) return false;
  return (
    a.title === b.title &&
    a.description === b.description &&
    (a.stateId ?? null) === (b.stateId ?? null) &&
    (a.assigneeId ?? null) === (b.assigneeId ?? null)
  );
}

function nextSnapshot(
  local: NonNullable<SyncSnapshot["local"]>,
  issue: LinearIssue,
  origin: "local" | "linear",
): SyncSnapshot {
  return { provider: "linear", local, remote: remoteValues(issue), lastOrigin: origin, lastError: null };
}

async function nextSortOrder(db: Db, status: ProjectTaskStatus): Promise<number> {
  const row = await db.one<Row>(
    `select coalesce(max(sort_order), -1) + 1 as next from project_tasks where status = $1`,
    [status],
  );
  return Number(row?.next ?? 0);
}

async function insertImportedIssue(
  db: Db,
  projectId: string,
  issue: LinearIssue,
  status: ProjectTaskStatus,
  config: LinearConfig,
): Promise<string> {
  const id = newId("ptask");
  const sortOrder = await nextSortOrder(db, status);
  const local = {
    title: issue.title,
    objective: issue.description ?? "",
    status,
    assigneeId: issue.assignee?.id ?? null,
  };
  await db.rows(
    `insert into project_tasks
       (id, project_id, title, objective, status, sort_order,
        external_source, external_id, external_identifier, external_number, external_url,
        external_metadata, external_state_id, external_state_name, external_state_type,
        external_updated_at, assignee_id, assignee_name, assignee_email,
        sync_state, last_synced_at)
     values ($1,$2,$3,$4,$5,$6,'linear',$7,$8,$9,$10,$11::jsonb,$12,$13,$14,$15,$16,$17,$18,$19::jsonb,now())`,
    [
      id,
      projectId,
      issue.title,
      issue.description ?? "",
      status,
      sortOrder,
      issue.id,
      issue.identifier,
      issue.number,
      issue.url,
      JSON.stringify({
        provider: "linear",
        issueId: issue.id,
        identifier: issue.identifier,
        number: issue.number,
        priority: issue.priority,
        team: issue.team,
        syncedAt: new Date().toISOString(),
      }),
      issue.state?.id ?? null,
      issue.state?.name ?? null,
      issue.state?.type ?? null,
      issue.updatedAt || null,
      issue.assignee?.id ?? null,
      issue.assignee?.name ?? null,
      issue.assignee?.email ?? null,
      JSON.stringify(nextSnapshot(local, issue, "linear")),
    ],
  );
  return id;
}

async function pullIssueIntoTask(
  db: Db,
  task: LocalTask,
  issue: LinearIssue,
  status: ProjectTaskStatus,
): Promise<void> {
  const local = {
    title: issue.title,
    objective: issue.description ?? "",
    status,
    assigneeId: issue.assignee?.id ?? null,
  };
  // Only over the row the sync compared: a card moved meanwhile keeps its move.
  const guard = unchangedLocalGuard(task, 17);
  await db.rows(
    `update project_tasks
        set title = $2, objective = $3, status = $4,
            external_identifier = $5, external_number = $6, external_url = $7,
            external_state_id = $8, external_state_name = $9, external_state_type = $10,
            external_updated_at = $11,
            assignee_id = $12, assignee_name = $13, assignee_email = $14,
            external_metadata = coalesce(external_metadata, '{}'::jsonb)
              || $15::jsonb,
            sync_state = $16::jsonb, last_synced_at = now(), updated_at = now()
      where id = $1 ${guard.sql}`,
    [
      task.id,
      issue.title,
      issue.description ?? "",
      status,
      issue.identifier,
      issue.number,
      issue.url,
      issue.state?.id ?? null,
      issue.state?.name ?? null,
      issue.state?.type ?? null,
      issue.updatedAt || null,
      issue.assignee?.id ?? null,
      issue.assignee?.name ?? null,
      issue.assignee?.email ?? null,
      JSON.stringify({ provider: "linear", issueId: issue.id, syncedAt: new Date().toISOString() }),
      JSON.stringify(nextSnapshot(local, issue, "linear")),
      ...guard.params,
    ],
  );
}

async function recordSyncError(db: Db, taskId: string, message: string): Promise<void> {
  const task = await db.one<Row>(`select sync_state from project_tasks where id = $1`, [taskId]);
  const snapshot = parseJson(task?.sync_state) as SyncSnapshot;
  await db.rows(
    `update project_tasks set sync_state = $2::jsonb, updated_at = now() where id = $1`,
    [taskId, JSON.stringify({ ...snapshot, lastError: message })],
  );
}

/**
 * Two-way sync for one Linear connection.
 *
 * The rule for agent starts is enforced here by construction: this function
 * only writes `project_tasks` rows and never calls the command service. A
 * status change read from Linear therefore updates the board but cannot start
 * an agent. The planner's own move path is the only place that starts work.
 */
export async function syncLinearIntegration(
  db: Db,
  integrationId: string,
  options: {
    projectId?: string;
    fetchImpl?: FetchLike;
    env?: NodeJS.ProcessEnv;
    maxIssues?: number;
    notify?: () => void;
  } = {},
): Promise<LinearSyncSummary> {
  const row = await db.one<Row>(`select * from project_integrations where id = $1`, [integrationId]);
  if (!row) throw new Error("Unknown integration");
  if (options.projectId && String(row.project_id) !== options.projectId) {
    throw new Error("The integration does not belong to this project");
  }
  if (String(row.provider) !== "linear") throw new Error("This integration is not a Linear connection");
  if (row.enabled === false) throw new Error("This Linear integration is disabled");

  const config = parseLinearConfig(row.config, options.env);
  if (!config.apiKey) {
    throw new Error(
      "Linear is not configured: add an API key to the project integration, or set LINEAR_API_KEY.",
    );
  }
  if (!config.teamId && !config.teamKey) {
    throw new Error("Linear is not configured: add the team id (or team key) for this project.");
  }
  const fetchImpl =
    options.fetchImpl ??
    (globalThis.fetch as unknown as FetchLike | undefined);
  if (!fetchImpl) throw new Error("No fetch implementation is available to talk to Linear");

  const client = createLinearClient(config, fetchImpl);
  let teamId = config.teamId;
  if (!teamId && config.teamKey) teamId = await resolveTeamId(client, config.teamKey);
  if (!teamId) throw new Error("Linear did not resolve a team for this connection");

  const summary = emptySummary(integrationId, String(row.project_id));
  const [states, issues, viewer] = await Promise.all([
    client.workflowStates(teamId),
    client.issues(teamId, options.maxIssues === undefined ? {} : { max: options.maxIssues }),
    config.assigneeId ? Promise.resolve(null) : client.viewer().catch(() => null),
  ]);
  const claimAssigneeId = config.assigneeId ?? viewer?.id ?? null;

  const localRows = await db.rows<Row>(
    `select * from project_tasks
      where project_id = $1
        and (external_source = 'linear' or external_source is null)
      order by created_at asc`,
    [String(row.project_id)],
  );
  const byExternalId = new Map<string, LocalTask>();
  const byIdentifier = new Map<string, LocalTask>();
  for (const taskRow of localRows) {
    const task = taskRow as unknown as LocalTask;
    if (task.external_id) byExternalId.set(String(task.external_id), task);
    if (task.external_identifier) byIdentifier.set(String(task.external_identifier), task);
  }

  const seen = new Set<string>();
  for (const issue of issues) {
    let existing = byExternalId.get(issue.id) ?? byIdentifier.get(issue.identifier);
    const remoteStatus = statusForLinearState(issue.state, config);
    if (!existing) {
      if (!config.importIssues) {
        summary.unchanged += 1;
        continue;
      }
      try {
        await insertImportedIssue(db, String(row.project_id), issue, remoteStatus, config);
        summary.imported += 1;
        seen.add(issue.id);
      } catch (err) {
        // A concurrent sync may have inserted the same issue. Re-read once
        // instead of failing the whole pass.
        const raced = await db.one<Row>(
          `select * from project_tasks where project_id = $1 and external_source = 'linear' and external_id = $2`,
          [String(row.project_id), issue.id],
        );
        if (raced) {
          existing = raced as unknown as LocalTask;
        } else {
          summary.errors.push(`${issue.identifier}: ${err instanceof Error ? err.message : String(err)}`);
          continue;
        }
      }
      if (!existing) continue;
    }
    seen.add(issue.id);

    const snapshot = snapshotOf(existing);
    const localNow = localValues(existing);
    const remoteNow = remoteValues(issue);
    const localChanged = snapshot.local ? !sameLocal(localNow, snapshot.local) : false;
    const remoteChanged = snapshot.remote ? !sameRemote(remoteNow, snapshot.remote) : true;

    if (localChanged && remoteChanged) {
      summary.conflicts += 1;
    }

    const push = localChanged && (config.conflictPolicy === "local" || !remoteChanged);
    const pull = remoteChanged && !push;

    if (push) {
      try {
        const targetState = linearStateForStatus(existing.status, states, config);
        const assigneeInput =
          existing.assignee_id ?? (snapshot.local?.assigneeId ? null : undefined);
        const input: {
          title: string;
          description: string | null;
          stateId?: string;
          assigneeId?: string | null;
        } = {
          title: existing.title,
          description: existing.objective || null,
        };
        // Only send a state/assignee the connection actually mapped. Sending
        // null for an unmapped status would clear the ticket in Linear.
        if (targetState) input.stateId = targetState.id;
        if (assigneeInput !== undefined) input.assigneeId = assigneeInput;
        const updated = await client.updateIssue(issue.id, input);
        const nextLocal = {
          title: existing.title,
          objective: existing.objective,
          status: existing.status,
          assigneeId: existing.assignee_id ?? null,
        };
        await db.rows(
          `update project_tasks
              set external_identifier = $2, external_number = $3, external_url = $4,
                  external_state_id = $5, external_state_name = $6, external_state_type = $7,
                  external_updated_at = $8, external_metadata = coalesce(external_metadata, '{}'::jsonb) || $9::jsonb,
                  sync_state = $10::jsonb, last_synced_at = now(), updated_at = now()
            where id = $1`,
          [
            existing.id,
            updated.identifier,
            updated.number,
            updated.url,
            updated.state?.id ?? null,
            updated.state?.name ?? null,
            updated.state?.type ?? null,
            updated.updatedAt || null,
            JSON.stringify({ provider: "linear", issueId: updated.id, syncedAt: new Date().toISOString() }),
            JSON.stringify(nextSnapshot(nextLocal, updated, "local")),
          ],
        );
        summary.pushedToRemote += 1;
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        summary.errors.push(`${issue.identifier}: ${message}`);
        await recordSyncError(db, existing.id, message);
      }
    } else if (pull) {
      await pullIssueIntoTask(db, existing, issue, remoteStatus);
      summary.updatedFromRemote += 1;
    } else {
      summary.unchanged += 1;
      // Refresh provider metadata even when the agreed values did not change,
      // so the ticket number/url/state stay current.
      await db.rows(
        `update project_tasks
            set external_identifier = $2, external_number = $3, external_url = $4,
                external_state_id = $5, external_state_name = $6, external_state_type = $7,
                external_updated_at = $8, last_synced_at = now()
          where id = $1`,
        [
          existing.id,
          issue.identifier,
          issue.number,
          issue.url,
          issue.state?.id ?? null,
          issue.state?.name ?? null,
          issue.state?.type ?? null,
          issue.updatedAt || null,
        ],
      );
    }
  }

  // Export local cards that have no ticket yet. This is deliberately opt-in
  // per connection; exporting every backlog idea into a team tracker is not a
  // universal default.
  if (config.exportTasks) {
    for (const taskRow of localRows) {
      const task = taskRow as unknown as LocalTask;
      if (task.external_id) continue;
      try {
        const created = await client.createIssue({
          teamId,
          title: task.title,
          description: task.objective || null,
          stateId: linearStateForStatus(task.status, states, config)?.id ?? null,
          assigneeId: task.assignee_id ?? null,
        });
        const local = localValues(task);
        await db.rows(
          `update project_tasks
              set external_source = 'linear', external_id = $2, external_identifier = $3,
                  external_number = $4, external_url = $5,
                  external_state_id = $6, external_state_name = $7, external_state_type = $8,
                  external_updated_at = $9,
                  external_metadata = coalesce(external_metadata, '{}'::jsonb) || $10::jsonb,
                  sync_state = $11::jsonb, last_synced_at = now(), updated_at = now()
            where id = $1`,
          [
            task.id,
            created.id,
            created.identifier,
            created.number,
            created.url,
            created.state?.id ?? null,
            created.state?.name ?? null,
            created.state?.type ?? null,
            created.updatedAt || null,
            JSON.stringify({ provider: "linear", issueId: created.id, syncedAt: new Date().toISOString() }),
            JSON.stringify(nextSnapshot(local, created, "local")),
          ],
        );
        summary.createdInRemote += 1;
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        summary.errors.push(`${task.title}: ${message}`);
        await recordSyncError(db, task.id, message);
      }
    }
  }

  await db.rows(
    `update project_integrations
        set status = $2::jsonb, last_synced_at = now(), updated_at = now()
      where id = $1`,
    [
      integrationId,
      JSON.stringify({
        state: summary.errors.length > 0 ? "error" : "ok",
        message: summary.errors.length > 0 ? summary.errors.slice(0, 3).join("; ") : null,
        stats: summarize(summary),
      }),
    ],
  );
  await publishIntegrationViews(db, { id: integrationId });
  options.notify?.();
  return summary;
}

async function resolveTeamId(client: LinearClient, teamKey: string): Promise<string> {
  const data = await client.query<{ teams: { nodes: Array<{ id: string; key: string }> } }>(
    /* graphql */ `query TeamsByKey { teams { nodes { id key } } }`,
  );
  const match = (data?.teams?.nodes ?? []).find(
    (team) => String(team.key).toLowerCase() === teamKey.toLowerCase(),
  );
  if (!match) throw new Error(`Linear team "${teamKey}" was not found`);
  return match.id;
}

export interface LinearProjectSyncResult {
  projectId: string;
  integrations: LinearSyncSummary[];
  errors: string[];
}

/**
 * Sync every enabled Linear connection on a project. One broken connection
 * never prevents another project or another provider from syncing.
 */
export async function syncLinearProject(
  db: Db,
  projectId: string,
  options: {
    integrationId?: string;
    fetchImpl?: FetchLike;
    env?: NodeJS.ProcessEnv;
    maxIssues?: number;
    notify?: () => void;
  } = {},
): Promise<LinearProjectSyncResult> {
  const rows = options.integrationId
    ? await db.rows<Row>(
        `select id from project_integrations
          where id = $1 and project_id = $2 and provider = 'linear'`,
        [options.integrationId, projectId],
      )
    : await db.rows<Row>(
        `select id from project_integrations
          where project_id = $1 and provider = 'linear' and enabled = true
          order by created_at asc`,
        [projectId],
      );
  const result: LinearProjectSyncResult = { projectId, integrations: [], errors: [] };
  for (const row of rows) {
    try {
      result.integrations.push(
        await syncLinearIntegration(db, String(row.id), {
          projectId,
          fetchImpl: options.fetchImpl,
          env: options.env,
          maxIssues: options.maxIssues,
          notify: options.notify,
        }),
      );
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      result.errors.push(message);
      await db.rows(
        `update project_integrations
            set status = $2::jsonb, updated_at = now()
          where id = $1`,
        [String(row.id), JSON.stringify({ state: "error", message })],
      );
      await publishIntegrationViews(db, { id: String(row.id) });
    }
  }
  options.notify?.();
  return result;
}

/** All enabled Linear connections, used by the background sync tick. */
export async function syncAllLinearIntegrations(
  db: Db,
  options: { fetchImpl?: FetchLike; env?: NodeJS.ProcessEnv; notify?: () => void } = {},
): Promise<{ projects: number; integrations: number; errors: string[] }> {
  const rows = await db.rows<Row>(
    `select id, project_id from project_integrations
      where provider = 'linear' and enabled = true
      order by created_at asc`,
  );
  const projects = new Set<string>();
  const errors: string[] = [];
  let integrations = 0;
  for (const row of rows) {
    try {
      await syncLinearIntegration(db, String(row.id), {
        projectId: String(row.project_id),
        fetchImpl: options.fetchImpl,
        env: options.env,
        notify: undefined,
      });
      projects.add(String(row.project_id));
      integrations += 1;
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      errors.push(message);
      await db.rows(
        `update project_integrations
            set status = $2::jsonb, updated_at = now()
          where id = $1`,
        [String(row.id), JSON.stringify({ state: "error", message })],
      );
      await publishIntegrationViews(db, { id: String(row.id) });
    }
  }
  if (integrations > 0) options.notify?.();
  return { projects: projects.size, integrations, errors };
}

/* ------------------------------------------------------------------ */
/* Claiming / assignment                                               */
/* ------------------------------------------------------------------ */

export interface ClaimResult {
  ok: boolean;
  claimed: boolean;
  required: boolean;
  assignee: { id: string; name: string; email: string | null } | null;
  integrationId: string | null;
  error: string | null;
}

/**
 * Claim a ticket for this install before work starts.
 *
 * The ticket is assigned to the connection's configured Linear user (or the
 * token's own viewer). A local card that is not tracker-backed is not an error;
 * it simply has nothing to claim. A tracker-backed card whose claim fails is
 * reported so the command path can refuse to start an agent on an unclaimed
 * ticket when the connection is configured.
 */
export async function claimLinearTask(
  db: Db,
  taskId: string,
  options: { fetchImpl?: FetchLike; env?: NodeJS.ProcessEnv; notify?: () => void } = {},
): Promise<ClaimResult> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [taskId]);
  if (!task) {
    return { ok: false, claimed: false, required: false, assignee: null, integrationId: null, error: "Unknown planning task" };
  }
  if (task.external_source !== "linear" || !task.external_id) {
    return { ok: true, claimed: false, required: false, assignee: null, integrationId: null, error: null };
  }
  const integration = await linearIntegrationForProject(db, String(task.project_id));
  if (!integration) {
    return {
      ok: true,
      claimed: false,
      required: false,
      assignee: null,
      integrationId: null,
      error: "This ticket has no enabled Linear connection; work can still start, but it was not claimed in Linear.",
    };
  }
  const config = parseLinearConfig(integration.config, options.env);
  if (!config.apiKey) {
    return {
      ok: false,
      claimed: false,
      required: true,
      assignee: null,
      integrationId: String(integration.id),
      error: "Linear is not configured for this project; the ticket could not be claimed.",
    };
  }
  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as unknown as FetchLike | undefined);
  if (!fetchImpl) {
    return {
      ok: false,
      claimed: false,
      required: true,
      assignee: null,
      integrationId: String(integration.id),
      error: "No fetch implementation is available to claim the Linear ticket.",
    };
  }
  const client = createLinearClient(config, fetchImpl);
  try {
    const assignee = config.assigneeId
      ? await resolveUser(client, config.assigneeId)
      : await client.viewer();
    if (!assignee) throw new Error("Linear did not return an assignee to claim the ticket with");
    const issue = await client.updateIssue(String(task.external_id), { assigneeId: assignee.id });
    const snapshot = parseJson(task.sync_state) as SyncSnapshot;
    // The claim agrees only the assignee with Linear. The rest of the local
    // snapshot stays as last synced, so the move that triggered the claim
    // (into In Progress) still reads as a local change and is pushed on the
    // next sync instead of being pulled back by a later remote edit.
    const next: SyncSnapshot = {
      ...snapshot,
      provider: "linear",
      local: {
        ...(snapshot.local ?? localValues(task as unknown as LocalTask)),
        assigneeId: assignee.id,
      },
      remote: {
        ...(snapshot.remote ?? {
          title: issue.title,
          description: issue.description ?? "",
          stateId: issue.state?.id ?? null,
          updatedAt: issue.updatedAt,
        }),
        assigneeId: issue.assignee?.id ?? assignee.id,
      },
      lastOrigin: "local",
      lastError: null,
    };
    await db.rows(
      `update project_tasks
          set assignee_id = $2, assignee_name = $3, assignee_email = $4,
              external_metadata = coalesce(external_metadata, '{}'::jsonb) || $5::jsonb,
              sync_state = $6::jsonb, last_synced_at = now(), updated_at = now()
        where id = $1`,
      [
        taskId,
        assignee.id,
        assignee.name,
        assignee.email,
        JSON.stringify({ provider: "linear", claimedAt: new Date().toISOString() }),
        JSON.stringify(next),
      ],
    );
    options.notify?.();
    return {
      ok: true,
      claimed: true,
      required: true,
      assignee,
      integrationId: String(integration.id),
      error: null,
    };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    await recordSyncError(db, taskId, message);
    return {
      ok: false,
      claimed: false,
      required: true,
      assignee: null,
      integrationId: String(integration.id),
      error: `Could not claim the Linear ticket: ${message}`,
    };
  }
}

async function resolveUser(client: LinearClient, userId: string): Promise<LinearUser | null> {
  const data = await client.query<{ user: any }>(
    /* graphql */ `query User($id: String!) { user(id: $id) { id name email } }`,
    { id: userId },
  );
  const user = data?.user;
  if (!user?.id) return null;
  return {
    id: String(user.id),
    name: String(user.name ?? ""),
    email: typeof user.email === "string" ? user.email : null,
  };
}

