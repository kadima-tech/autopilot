import type { ProjectTaskStatus } from "@autopilot/contracts";
import type { Db } from "../db";
import { deliveryClosingPhrase } from "./delivery";
import { newId } from "./ids";
import {
  mapProjectIntegrationView,
  parseJson,
  type ProjectIntegrationDriver,
} from "./project-integrations";
import { slugify } from "./slug";

type Row = Record<string, any>;

/**
 * GitHub Issues is configured per project, like Linear.
 *
 * A GitHub repository does not have workflow states or a team id: an issue is
 * either open or closed. The board's richer columns are therefore mapped at the
 * two boundaries (open/closed) and everything in between stays local. The
 * connection owns the repository, the token and the claim identity, so one
 * project can point at `acme/web` and another at `acme/api`.
 */
export interface GithubConfig {
  token: string;
  owner: string;
  repo: string;
  /** GitHub.com by default; overridable for GitHub Enterprise and tests. */
  apiBaseUrl: string;
  /** Login used when this install claims an issue. Defaults to the token owner. */
  assigneeLogin: string | null;
  /** Pull issues from the repository onto the project board. */
  importIssues: boolean;
  /** Create GitHub issues for local planning tasks that have no ticket. */
  exportTasks: boolean;
  /** Start an agent when a card is moved to In Progress here. */
  autoStart: boolean;
  /** Issues carrying any of these labels are not imported. */
  excludeLabels: string[];
  /**
   * Upper bound for one polling pass. GitHub rate-limits by request, so a pass
   * reads at most this many issues; 1,000 is ten 100-item pages.
   */
  maxIssues: number;
  /**
   * When both sides changed since the last pass, local is the default winner:
   * the person moving the card in the planner is the strongest signal.
   */
  conflictPolicy: "local" | "remote";
  /**
   * Whether the server has a GitHub OAuth App client id configured. The UI uses
   * this to explain the one-time setup instead of failing when the user clicks
   * Connect with GitHub.
   */
  oauthAvailable: boolean;
  /** Account and scopes recorded when the token came from the OAuth flow. */
  oauthLogin: string | null;
  oauthScopes: string[];
  oauthConnectedAt: string | null;
}

export const GITHUB_API_URL = "https://api.github.com";
export const GITHUB_DEFAULT_MAX_ISSUES = 1_000;
export const GITHUB_MAX_ISSUES = 5_000;
const GITHUB_PAGE_SIZE = 100;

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

function labelList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const labels: string[] = [];
  for (const entry of value) {
    const label = typeof entry === "string" ? entry.trim() : "";
    if (!label) continue;
    const key = label.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    labels.push(label);
  }
  return labels;
}

/** `acme/web`, or `owner` + `repo` separately. */
export function parseGithubRepository(value: unknown): { owner: string; repo: string } {
  const raw = asRecord(typeof value === "string" ? parseJson(value) : value);
  const repository = text(raw.repository);
  const split = repository.includes("/") ? repository.split("/") : [];
  const owner = text(raw.owner) || text(split[0]);
  const repo = text(raw.repo) || text(split[1]);
  return { owner, repo };
}

export function parseGithubConfig(
  value: unknown,
  env: NodeJS.ProcessEnv = process.env,
): GithubConfig {
  const raw = asRecord(typeof value === "string" ? parseJson(value) : value);
  const { owner, repo } = parseGithubRepository(raw);
  const repository = text(raw.repository);
  if (repository && (!owner || !repo)) {
    throw new Error('GitHub repository must be written as "owner/name"');
  }
  const requestedMax = Number(raw.maxIssues);
  const maxIssues =
    Number.isFinite(requestedMax) && requestedMax > 0
      ? Math.min(GITHUB_MAX_ISSUES, Math.max(1, Math.floor(requestedMax)))
      : GITHUB_DEFAULT_MAX_ISSUES;
  return {
    token: text(raw.token) || text(env.GITHUB_TOKEN),
    owner,
    repo,
    apiBaseUrl: (text(raw.apiBaseUrl) || GITHUB_API_URL).replace(/\/+$/, ""),
    assigneeLogin: text(raw.assigneeLogin) || null,
    importIssues: bool(raw.importIssues, true),
    exportTasks: bool(raw.exportTasks, true),
    autoStart: bool(raw.autoStart, true),
    excludeLabels: labelList(raw.excludeLabels),
    maxIssues,
    conflictPolicy: raw.conflictPolicy === "remote" ? "remote" : "local",
    oauthAvailable: Boolean(
      text(env.GITHUB_OAUTH_CLIENT_ID) || text(env.GITHUB_CLIENT_ID),
    ),
    oauthLogin: text(raw.oauthLogin) || null,
    oauthScopes: Array.isArray(raw.oauthScopes)
      ? raw.oauthScopes.filter((scope: unknown): scope is string => typeof scope === "string")
      : [],
    oauthConnectedAt: text(raw.oauthConnectedAt) || null,
  };
}

export const githubIntegrationDriver: ProjectIntegrationDriver<GithubConfig> = {
  provider: "github",
  label: "GitHub Issues",
  parseConfig: parseGithubConfig,
  configured: (config) => Boolean(config.token && config.owner && config.repo),
  publicConfig: (config) => ({
    hasToken: Boolean(config.token),
    tokenSource: config.oauthConnectedAt ? "oauth" : config.token ? "token" : null,
    oauthLogin: config.oauthLogin,
    oauthScopes: config.oauthScopes,
    oauthAvailable: config.oauthAvailable,
    owner: config.owner,
    repo: config.repo,
    repository: config.owner && config.repo ? `${config.owner}/${config.repo}` : "",
    assigneeLogin: config.assigneeLogin,
    importIssues: config.importIssues,
    exportTasks: config.exportTasks,
    autoStart: config.autoStart,
    excludeLabels: config.excludeLabels,
    maxIssues: config.maxIssues,
    conflictPolicy: config.conflictPolicy,
  }),
};

/* ------------------------------------------------------------------ */
/* GitHub REST transport                                               */
/* ------------------------------------------------------------------ */

/**
 * Narrow fetch shape so the API package does not need DOM types in tests.
 * `headers` is optional because a fake may not model GitHub's rate-limit
 * headers, while a real Response always does.
 */
export type GithubFetchLike = (
  input: string,
  init?: {
    method?: string;
    headers?: Record<string, string>;
    body?: string;
  },
) => Promise<{
  ok: boolean;
  status: number;
  json(): Promise<any>;
  text?(): Promise<string>;
  headers?: { get(name: string): string | null };
}>;

export interface GithubRepositorySummary {
  fullName: string;
  owner: string;
  name: string;
  private: boolean;
  defaultBranch: string | null;
  description: string | null;
  htmlUrl: string;
  pushedAt: string | null;
}

export interface GithubRepositoryList {
  repositories: GithubRepositorySummary[];
  /** True when the page cap stopped the read before GitHub ran out. */
  truncated: boolean;
}

const GITHUB_REPOSITORY_PAGE_SIZE = 100;
const GITHUB_REPOSITORY_PAGE_LIMIT = 10;
export const GITHUB_MAX_REPOSITORIES = GITHUB_REPOSITORY_PAGE_SIZE * GITHUB_REPOSITORY_PAGE_LIMIT;

/**
 * One authenticated GET against the GitHub REST API.
 *
 * Repository discovery runs before a connection has an owner/repo, so it
 * cannot go through `createGithubClient` (which requires a repository). Both
 * paths share this request so credential, rate-limit and error handling stay
 * identical.
 */
async function githubApiRequest(
  config: Pick<GithubConfig, "token" | "apiBaseUrl">,
  fetchImpl: GithubFetchLike,
  pathName: string,
  init: { method?: string; body?: unknown } = {},
): Promise<any> {
  if (!config.token) {
    throw new Error(
      "GitHub Issues has no credential: connect the project with GitHub OAuth, or set GITHUB_TOKEN.",
    );
  }
  const base = config.apiBaseUrl.replace(/\/+$/, "");
  let response;
  try {
    response = await fetchImpl(`${base}${pathName}`, {
      method: init.method ?? "GET",
      headers: {
        accept: "application/vnd.github+json",
        "x-github-api-version": "2022-11-28",
        authorization: `Bearer ${config.token}`,
        ...(init.body === undefined ? {} : { "content-type": "application/json" }),
      },
      ...(init.body === undefined ? {} : { body: JSON.stringify(init.body) }),
    });
  } catch (err) {
    throw new Error(
      `Could not reach GitHub: ${err instanceof Error ? err.message : String(err)}`,
    );
  }

  let payload: any = {};
  if (typeof response.text === "function") {
    const raw = await response.text().catch(() => "");
    if (raw) {
      try {
        payload = JSON.parse(raw);
      } catch {
        payload = { message: raw.slice(0, 300) };
      }
    }
  } else {
    payload = await response.json().catch(() => ({}));
  }

  if (!response.ok) {
    const detail =
      typeof payload?.message === "string" && payload.message
        ? payload.message
        : `HTTP ${response.status}`;
    if (response.status === 401) {
      throw new Error(
        `GitHub rejected the credential: ${detail}. Reconnect with GitHub OAuth or use a token with Issues read/write access to this repository.`,
      );
    }
    const remaining = response.headers?.get("x-ratelimit-remaining");
    if ((response.status === 403 || response.status === 429) && remaining === "0") {
      const reset = response.headers?.get("x-ratelimit-reset");
      const when = reset ? new Date(Number(reset) * 1000).toISOString() : "later";
      throw new Error(`GitHub API rate limit reached; retry after ${when}`);
    }
    throw new Error(`GitHub rejected the request: ${detail}`);
  }
  return payload;
}

function mapGithubRepository(node: any): GithubRepositorySummary | null {
  const fullName = text(node?.full_name);
  const owner = text(node?.owner?.login);
  const name = text(node?.name);
  if (!fullName || !owner || !name) return null;
  return {
    fullName,
    owner,
    name,
    private: node?.private === true,
    defaultBranch: text(node?.default_branch) || null,
    description: text(node?.description) || null,
    htmlUrl: text(node?.html_url) || `https://github.com/${fullName}`,
    pushedAt: text(node?.pushed_at) || null,
  };
}

/**
 * Repositories the connected account can see, for the link picker.
 *
 * GitHub pages `/user/repos`; the picker needs a stable list it can search
 * instantly, so this reads up to 1,000 entries and reports when the cap was
 * reached. The query filters on the server so a client never has to download
 * entries it will hide anyway.
 */
export async function listGithubRepositories(
  config: Pick<GithubConfig, "token" | "apiBaseUrl">,
  fetchImpl: GithubFetchLike,
  options: { query?: string; maxRepositories?: number } = {},
): Promise<GithubRepositoryList> {
  const query = text(options.query).toLowerCase();
  const requested = Number(options.maxRepositories);
  const max = Number.isFinite(requested) && requested > 0
    ? Math.min(GITHUB_MAX_REPOSITORIES, Math.max(1, Math.floor(requested)))
    : GITHUB_MAX_REPOSITORIES;

  const repositories: GithubRepositorySummary[] = [];
  const seen = new Set<string>();
  let truncated = false;

  for (let page = 1; page <= GITHUB_REPOSITORY_PAGE_LIMIT; page += 1) {
    const payload = await githubApiRequest(
      config,
      fetchImpl,
      `/user/repos?per_page=${GITHUB_REPOSITORY_PAGE_SIZE}&page=${page}&sort=full_name&direction=asc`,
    );
    if (!Array.isArray(payload)) {
      throw new Error("GitHub returned an unexpected repository list");
    }

    for (const node of payload) {
      const repository = mapGithubRepository(node);
      if (!repository) continue;
      const key = repository.fullName.toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      if (
        query &&
        !repository.fullName.toLowerCase().includes(query) &&
        !(repository.description ?? "").toLowerCase().includes(query)
      ) {
        continue;
      }
      repositories.push(repository);
      if (repositories.length >= max) {
        truncated = true;
        break;
      }
    }

    if (truncated || payload.length < GITHUB_REPOSITORY_PAGE_SIZE) break;
  }

  return { repositories, truncated };
}

export interface GithubUser {
  id: string;
  login: string;
  name: string | null;
  email: string | null;
}

export interface GithubIssue {
  id: string;
  number: number;
  title: string;
  body: string | null;
  state: "open" | "closed";
  stateReason: string | null;
  url: string;
  updatedAt: string;
  labels: string[];
  assignee: GithubUser | null;
  assignees: GithubUser[];
  /** GitHub reports pull requests through the issues endpoint too. */
  isPullRequest: boolean;
  repository: { owner: string; repo: string };
}

export interface GithubIssueUpdate {
  title?: string;
  body?: string | null;
  state?: "open" | "closed";
  stateReason?: "completed" | "not_planned" | null;
  assignees?: string[];
}

export interface GithubClient {
  request<T>(path: string, init?: { method?: string; body?: unknown }): Promise<T>;
  viewer(): Promise<GithubUser>;
  repository(): Promise<{ owner: string; repo: string; private: boolean }>;
  issues(options?: { max?: number }): Promise<{ issues: GithubIssue[]; truncated: boolean }>;
  updateIssue(number: number, input: GithubIssueUpdate): Promise<GithubIssue>;
  createIssue(input: { title: string; body?: string | null; assignees?: string[] }): Promise<GithubIssue>;
  claimIssue(number: number, login: string): Promise<GithubIssue>;
  comment(number: number, body: string): Promise<void>;
}

function mapGithubUser(node: any): GithubUser {
  const login = String(node?.login ?? "");
  return {
    id: login,
    login,
    name: typeof node?.name === "string" && node.name.trim() ? node.name : null,
    email: typeof node?.email === "string" ? node.email : null,
  };
}

function mapGithubIssue(
  node: any,
  repository: { owner: string; repo: string },
): GithubIssue {
  const labels = Array.isArray(node?.labels)
    ? node.labels
        .map((label: any) => (typeof label === "string" ? label : String(label?.name ?? "")))
        .filter(Boolean)
    : [];
  const assignees = Array.isArray(node?.assignees) ? node.assignees.map(mapGithubUser) : [];
  return {
    id: String(node?.id ?? node?.number ?? ""),
    number: Number(node?.number ?? 0),
    title: String(node?.title ?? ""),
    body: typeof node?.body === "string" ? node.body : null,
    state: node?.state === "closed" ? "closed" : "open",
    stateReason: typeof node?.state_reason === "string" ? node.state_reason : null,
    url: String(node?.html_url ?? node?.url ?? ""),
    updatedAt: String(node?.updated_at ?? ""),
    labels,
    assignee: node?.assignee ? mapGithubUser(node.assignee) : (assignees[0] ?? null),
    assignees,
    isPullRequest: Boolean(node?.pull_request),
    repository,
  };
}

export function githubIssueReference(issue: {
  repository: { owner: string; repo: string };
  number: number;
}): string {
  return `${issue.repository.owner}/${issue.repository.repo}#${issue.number}`;
}

export function createGithubClient(config: GithubConfig, fetchImpl: GithubFetchLike): GithubClient {
  if (!config.token) {
    throw new Error(
      "GitHub Issues has no credential: connect the project with GitHub OAuth, or set GITHUB_TOKEN.",
    );
  }
  if (!config.owner || !config.repo) {
    throw new Error("A GitHub repository (owner/name) is required");
  }

  const repository = { owner: config.owner, repo: config.repo };

  const request = <T>(
    path: string,
    init: { method?: string; body?: unknown } = {},
  ): Promise<T> => githubApiRequest(config, fetchImpl, path, init) as Promise<T>;

  const updateIssue = async (number: number, input: GithubIssueUpdate): Promise<GithubIssue> => {
    const payload: Record<string, unknown> = {};
    if (input.title !== undefined) payload.title = input.title;
    if (input.body !== undefined) payload.body = input.body ?? "";
    if (input.state !== undefined) payload.state = input.state;
    if (input.state === "closed" && input.stateReason) payload.state_reason = input.stateReason;
    if (input.assignees !== undefined) payload.assignees = input.assignees;
    const node = await request<any>(`/repos/${config.owner}/${config.repo}/issues/${number}`, {
      method: "PATCH",
      body: payload,
    });
    return mapGithubIssue(node, repository);
  };

  return {
    request,
    async viewer() {
      const node = await request<any>(`/user`);
      if (!node?.login) throw new Error("GitHub did not return the authenticated user");
      return mapGithubUser(node);
    },
    async repository() {
      const node = await request<any>(`/repos/${config.owner}/${config.repo}`);
      return {
        owner: String(node?.owner?.login ?? config.owner),
        repo: String(node?.name ?? config.repo),
        private: Boolean(node?.private),
      };
    },
    async issues(options = {}) {
      const requested =
        typeof options.max === "number" && Number.isFinite(options.max)
          ? Math.max(1, Math.floor(options.max))
          : GITHUB_DEFAULT_MAX_ISSUES;
      const max = Math.min(GITHUB_MAX_ISSUES, requested);
      const issues: GithubIssue[] = [];
      let page = 1;
      let truncated = false;
      for (;;) {
        const nodes = await request<any[]>(
          `/repos/${config.owner}/${config.repo}/issues` +
            `?state=all&per_page=${GITHUB_PAGE_SIZE}&page=${page}&sort=updated&direction=desc`,
        );
        const list = Array.isArray(nodes) ? nodes : [];
        for (const node of list) {
          if (issues.length >= max) {
            truncated = true;
            break;
          }
          issues.push(mapGithubIssue(node, repository));
        }
        if (truncated) break;
        if (list.length < GITHUB_PAGE_SIZE) break;
        // A full page that exactly filled the cap may have a next page; report
        // the cap rather than silently pretending the repository ended.
        if (issues.length >= max) {
          truncated = true;
          break;
        }
        page += 1;
      }
      return { issues, truncated };
    },
    updateIssue,
    async createIssue(input) {
      const payload: Record<string, unknown> = {
        title: input.title,
        body: input.body ?? "",
      };
      if (input.assignees !== undefined) payload.assignees = input.assignees;
      const node = await request<any>(`/repos/${config.owner}/${config.repo}/issues`, {
        method: "POST",
        body: payload,
      });
      return mapGithubIssue(node, repository);
    },
    async claimIssue(number, login) {
      const node = await request<any>(
        `/repos/${config.owner}/${config.repo}/issues/${number}/assignees`,
        { method: "POST", body: { assignees: [login] } },
      );
      return mapGithubIssue(node, repository);
    },
    async comment(number, body) {
      await request(`/repos/${config.owner}/${config.repo}/issues/${number}/comments`, {
        method: "POST",
        body: { body },
      });
    },
  };
}

/* ------------------------------------------------------------------ */
/* State mapping and issue pairing (pure)                              */
/* ------------------------------------------------------------------ */

/**
 * Map a GitHub issue to a board column.
 *
 * Open/closed is the only remote state. A closed issue marked "not planned"
 * becomes Cancelled so the board does not call abandoned work Done. Open issues
 * land in Planned; moving a card locally is what advances it.
 */
export function statusForGithubIssue(
  issue: Pick<GithubIssue, "state" | "stateReason">,
): ProjectTaskStatus {
  if (issue.state !== "closed") return "planned";
  return issue.stateReason === "not_planned" ? "cancelled" : "done";
}

/** Pick the remote state for a board column. */
export function githubStateForStatus(status: ProjectTaskStatus): {
  state: "open" | "closed";
  stateReason?: "completed" | "not_planned";
} {
  if (status === "done") return { state: "closed", stateReason: "completed" };
  if (status === "cancelled") return { state: "closed", stateReason: "not_planned" };
  return { state: "open" };
}

export interface GithubIssueRef {
  owner: string;
  repo: string;
  number: number;
}

/**
 * Branch name for a GitHub-backed planning task.
 *
 * The issue number is part of the branch so a branch can be paired back to its
 * issue even after a restart or a rename. Linear tasks keep the platform's
 * original branch shape.
 */
export function githubIssueBranch(title: string, workstreamId: string, issue: GithubIssueRef): string {
  return `agent/gh-${issue.number}-${slugify(title)}-${workstreamId.slice(-5)}`;
}

/**
 * Add a closing keyword to a PR body.
 *
 * Same-repository issues use the short `Closes #123`, which GitHub turns into an
 * automatic close when the PR merges. A cross-repository issue gets the fully
 * qualified reference so the link still resolves.
 */
export function withGithubIssueClosingReference(
  body: string,
  issue: GithubIssueRef,
  repositorySlug: string | null,
): string {
  const sameRepository =
    (repositorySlug ?? "").toLowerCase() === `${issue.owner}/${issue.repo}`.toLowerCase();
  const closing = deliveryClosingPhrase(
    {
      provider: "github",
      reference: sameRepository ? `#${issue.number}` : `${issue.owner}/${issue.repo}#${issue.number}`,
      key: `#${issue.number}`,
      url: null,
      repository: `${issue.owner}/${issue.repo}`,
    },
    false,
  );
  if (body.includes(closing)) return body;
  return [body.trimEnd(), "", closing].join("\n");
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
    state: "open" | "closed";
    stateReason: string | null;
    assigneeId: string | null;
    updatedAt: string;
  };
  provider?: string;
  lastOrigin?: "local" | "github";
  lastError?: string | null;
  lastStartError?: string | null;
}

export interface GithubSyncSummary {
  integrationId: string;
  projectId: string;
  provider: "github";
  imported: number;
  updatedFromRemote: number;
  pushedToRemote: number;
  createdInRemote: number;
  claimed: number;
  skipped: number;
  unchanged: number;
  conflicts: number;
  errors: string[];
  started: number;
}

function emptySummary(integrationId: string, projectId: string): GithubSyncSummary {
  return {
    integrationId,
    projectId,
    provider: "github",
    imported: 0,
    updatedFromRemote: 0,
    pushedToRemote: 0,
    createdInRemote: 0,
    claimed: 0,
    skipped: 0,
    unchanged: 0,
    conflicts: 0,
    errors: [],
    started: 0,
  };
}

function summarize(summary: GithubSyncSummary): Record<string, number> {
  return {
    imported: summary.imported,
    updatedFromRemote: summary.updatedFromRemote,
    pushedToRemote: summary.pushedToRemote,
    createdInRemote: summary.createdInRemote,
    skipped: summary.skipped,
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

function remoteValues(issue: GithubIssue): NonNullable<SyncSnapshot["remote"]> {
  return {
    title: issue.title,
    description: issue.body ?? "",
    state: issue.state,
    stateReason: issue.stateReason,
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
    a.state === b.state &&
    (a.stateReason ?? null) === (b.stateReason ?? null) &&
    (a.assigneeId ?? null) === (b.assigneeId ?? null)
  );
}

function nextSnapshot(
  local: NonNullable<SyncSnapshot["local"]>,
  issue: GithubIssue,
  origin: "local" | "github",
): SyncSnapshot {
  return {
    provider: "github",
    local,
    remote: remoteValues(issue),
    lastOrigin: origin,
    lastError: null,
  };
}

function excludedByLabel(issue: GithubIssue, labels: string[]): boolean {
  if (labels.length === 0) return false;
  const blocked = new Set(labels.map((label) => label.toLowerCase()));
  return issue.labels.some((label) => blocked.has(label.toLowerCase()));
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
  issue: GithubIssue,
  status: ProjectTaskStatus,
): Promise<string> {
  const id = newId("ptask");
  const sortOrder = await nextSortOrder(db, status);
  const identifier = githubIssueReference(issue);
  const stateType =
    issue.state === "closed"
      ? issue.stateReason === "not_planned"
        ? "cancelled"
        : "completed"
      : "open";
  const local = {
    title: issue.title,
    objective: issue.body ?? "",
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
     values ($1,$2,$3,$4,$5,$6,'github',$7,$8,$9,$10,$11::jsonb,$12,$13,$14,$15,$16,$17,$18,$19::jsonb,now())`,
    [
      id,
      projectId,
      issue.title,
      issue.body ?? "",
      status,
      sortOrder,
      issue.id,
      identifier,
      issue.number,
      issue.url,
      JSON.stringify({
        provider: "github",
        issueId: issue.id,
        identifier,
        number: issue.number,
        repository: issue.repository,
        labels: issue.labels,
        stateReason: issue.stateReason,
        syncedAt: new Date().toISOString(),
      }),
      issue.state,
      issue.state === "closed" ? "Closed" : "Open",
      stateType,
      issue.updatedAt || null,
      issue.assignee?.id ?? null,
      issue.assignee?.name ?? issue.assignee?.login ?? null,
      issue.assignee?.email ?? null,
      JSON.stringify(nextSnapshot(local, issue, "github")),
    ],
  );
  return id;
}

async function pullIssueIntoTask(
  db: Db,
  task: LocalTask,
  issue: GithubIssue,
  status: ProjectTaskStatus,
): Promise<void> {
  const identifier = githubIssueReference(issue);
  const stateType =
    issue.state === "closed"
      ? issue.stateReason === "not_planned"
        ? "cancelled"
        : "completed"
      : "open";
  const local = {
    title: issue.title,
    objective: issue.body ?? "",
    status,
    assigneeId: issue.assignee?.id ?? null,
  };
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
      where id = $1`,
    [
      task.id,
      issue.title,
      issue.body ?? "",
      status,
      identifier,
      issue.number,
      issue.url,
      issue.state,
      issue.state === "closed" ? "Closed" : "Open",
      stateType,
      issue.updatedAt || null,
      issue.assignee?.id ?? null,
      issue.assignee?.name ?? issue.assignee?.login ?? null,
      issue.assignee?.email ?? null,
      JSON.stringify({ provider: "github", issueId: issue.id, syncedAt: new Date().toISOString() }),
      JSON.stringify(nextSnapshot(local, issue, "github")),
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
 * Two-way sync for one GitHub Issues connection.
 *
 * As with Linear, this only writes `project_tasks` rows. A remote close or
 * assignment updates the board but never starts an agent; the planner's own
 * move path is the only place that starts work.
 */
export async function syncGithubIntegration(
  db: Db,
  integrationId: string,
  options: {
    projectId?: string;
    fetchImpl?: GithubFetchLike;
    env?: NodeJS.ProcessEnv;
    maxIssues?: number;
    notify?: () => void;
  } = {},
): Promise<GithubSyncSummary> {
  const row = await db.one<Row>(`select * from project_integrations where id = $1`, [integrationId]);
  if (!row) throw new Error("Unknown integration");
  if (options.projectId && String(row.project_id) !== options.projectId) {
    throw new Error("The integration does not belong to this project");
  }
  if (String(row.provider) !== "github") {
    throw new Error("This integration is not a GitHub Issues connection");
  }
  if (row.enabled === false) throw new Error("This GitHub Issues integration is disabled");

  const config = parseGithubConfig(row.config, options.env);
  if (!config.token) {
    throw new Error(
      "GitHub Issues is not configured: connect the project with GitHub OAuth, or set GITHUB_TOKEN.",
    );
  }
  if (!config.owner || !config.repo) {
    throw new Error('GitHub Issues is not configured: add the repository as "owner/name".');
  }
  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as unknown as GithubFetchLike | undefined);
  if (!fetchImpl) throw new Error("No fetch implementation is available to talk to GitHub");

  const client = createGithubClient(config, fetchImpl);
  const summary = emptySummary(integrationId, String(row.project_id));
  const maxIssues = options.maxIssues ?? config.maxIssues;
  const { issues, truncated } = await client.issues({ max: maxIssues });
  if (truncated) {
    summary.errors.push(
      `Stopped at the ${maxIssues}-issue polling cap; raise maxIssues on the connection to read more.`,
    );
  }

  const localRows = await db.rows<Row>(
    `select * from project_tasks
      where project_id = $1
        and (external_source = 'github' or external_source is null)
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

  for (const issue of issues) {
    // GitHub lists pull requests through the issues endpoint. They are not
    // tickets and must never become cards.
    if (issue.isPullRequest) {
      summary.skipped += 1;
      continue;
    }
    if (excludedByLabel(issue, config.excludeLabels)) {
      summary.skipped += 1;
      continue;
    }

    const identifier = githubIssueReference(issue);
    let existing = byExternalId.get(issue.id) ?? byIdentifier.get(identifier);
    const remoteStatus = statusForGithubIssue(issue);
    if (!existing) {
      if (!config.importIssues) {
        summary.unchanged += 1;
        continue;
      }
      try {
        await insertImportedIssue(db, String(row.project_id), issue, remoteStatus);
        summary.imported += 1;
      } catch (err) {
        // A concurrent sync may have inserted the same issue. Re-read once
        // instead of failing the whole pass.
        const raced = await db.one<Row>(
          `select * from project_tasks where project_id = $1 and external_source = 'github' and external_id = $2`,
          [String(row.project_id), issue.id],
        );
        if (raced) {
          existing = raced as unknown as LocalTask;
        } else {
          summary.errors.push(`${identifier}: ${err instanceof Error ? err.message : String(err)}`);
          continue;
        }
      }
      if (!existing) continue;
    }

    const snapshot = snapshotOf(existing);
    const localNow = localValues(existing);
    const remoteNow = remoteValues(issue);
    const localChanged = snapshot.local ? !sameLocal(localNow, snapshot.local) : false;
    const remoteChanged = snapshot.remote ? !sameRemote(remoteNow, snapshot.remote) : true;

    if (localChanged && remoteChanged) summary.conflicts += 1;

    const push = localChanged && (config.conflictPolicy === "local" || !remoteChanged);
    const pull = remoteChanged && !push;

    if (push) {
      try {
        const state = githubStateForStatus(existing.status);
        const input: GithubIssueUpdate = {
          title: existing.title,
          body: existing.objective || "",
          state: state.state,
          ...(state.state === "closed" ? { stateReason: state.stateReason ?? null } : {}),
        };
        // Assignees replace the whole list. Only touch it when the local side
        // actually changed the assignment, so a remote assignee is not cleared
        // by an unrelated title or status edit.
        if ((snapshot.local?.assigneeId ?? null) !== (existing.assignee_id ?? null)) {
          input.assignees = existing.assignee_id ? [existing.assignee_id] : [];
        }
        const updated = await client.updateIssue(issue.number, input);
        const nextLocal = {
          title: existing.title,
          objective: existing.objective,
          status: existing.status,
          assigneeId: existing.assignee_id ?? null,
        };
        const updatedIdentifier = githubIssueReference(updated);
        await db.rows(
          `update project_tasks
              set external_identifier = $2, external_number = $3, external_url = $4,
                  external_state_id = $5, external_state_name = $6, external_state_type = $7,
                  external_updated_at = $8, external_metadata = coalesce(external_metadata, '{}'::jsonb) || $9::jsonb,
                  sync_state = $10::jsonb, last_synced_at = now(), updated_at = now()
            where id = $1`,
          [
            existing.id,
            updatedIdentifier,
            updated.number,
            updated.url,
            updated.state,
            updated.state === "closed" ? "Closed" : "Open",
            updated.state === "closed"
              ? updated.stateReason === "not_planned"
                ? "cancelled"
                : "completed"
              : "open",
            updated.updatedAt || null,
            JSON.stringify({ provider: "github", issueId: updated.id, syncedAt: new Date().toISOString() }),
            JSON.stringify(nextSnapshot(nextLocal, updated, "local")),
          ],
        );
        summary.pushedToRemote += 1;
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        summary.errors.push(`${identifier}: ${message}`);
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
          identifier,
          issue.number,
          issue.url,
          issue.state,
          issue.state === "closed" ? "Closed" : "Open",
          issue.state === "closed"
            ? issue.stateReason === "not_planned"
              ? "cancelled"
              : "completed"
            : "open",
          issue.updatedAt || null,
        ],
      );
    }
  }

  // Export local cards that have no provider identity yet. This is opt-in per
  // connection; exporting every backlog idea into a team repository is not a
  // universal default.
  if (config.exportTasks) {
    for (const taskRow of localRows) {
      const task = taskRow as unknown as LocalTask;
      if (task.external_id) continue;
      try {
        const created = await client.createIssue({
          title: task.title,
          body: task.objective || "",
          ...(task.assignee_id ? { assignees: [task.assignee_id] } : {}),
        });
        const state = githubStateForStatus(task.status);
        const settled =
          state.state === "closed"
            ? await client.updateIssue(created.number, {
                state: state.state,
                stateReason: state.stateReason ?? null,
              })
            : created;
        const identifier = githubIssueReference(settled);
        const local = localValues(task);
        await db.rows(
          `update project_tasks
              set external_source = 'github', external_id = $2, external_identifier = $3,
                  external_number = $4, external_url = $5,
                  external_state_id = $6, external_state_name = $7, external_state_type = $8,
                  external_updated_at = $9,
                  external_metadata = coalesce(external_metadata, '{}'::jsonb) || $10::jsonb,
                  sync_state = $11::jsonb, last_synced_at = now(), updated_at = now()
            where id = $1`,
          [
            task.id,
            settled.id,
            identifier,
            settled.number,
            settled.url,
            settled.state,
            settled.state === "closed" ? "Closed" : "Open",
            settled.state === "closed"
              ? settled.stateReason === "not_planned"
                ? "cancelled"
                : "completed"
              : "open",
            settled.updatedAt || null,
            JSON.stringify({ provider: "github", issueId: settled.id, syncedAt: new Date().toISOString() }),
            JSON.stringify(nextSnapshot(local, settled, "local")),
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
  options.notify?.();
  return summary;
}

export interface GithubProjectSyncResult {
  projectId: string;
  integrations: GithubSyncSummary[];
  errors: string[];
}

/**
 * Sync every enabled GitHub Issues connection on a project. One broken
 * connection never prevents another project or another provider from syncing.
 */
export async function syncGithubProject(
  db: Db,
  projectId: string,
  options: {
    integrationId?: string;
    fetchImpl?: GithubFetchLike;
    env?: NodeJS.ProcessEnv;
    maxIssues?: number;
    notify?: () => void;
  } = {},
): Promise<GithubProjectSyncResult> {
  const rows = options.integrationId
    ? await db.rows<Row>(
        `select id from project_integrations
          where id = $1 and project_id = $2 and provider = 'github'`,
        [options.integrationId, projectId],
      )
    : await db.rows<Row>(
        `select id from project_integrations
          where project_id = $1 and provider = 'github' and enabled = true
          order by created_at asc`,
        [projectId],
      );
  const result: GithubProjectSyncResult = { projectId, integrations: [], errors: [] };
  for (const row of rows) {
    try {
      result.integrations.push(
        await syncGithubIntegration(db, String(row.id), {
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
    }
  }
  options.notify?.();
  return result;
}

/** All enabled GitHub Issues connections, used by the background sync tick. */
export async function syncAllGithubIntegrations(
  db: Db,
  options: { fetchImpl?: GithubFetchLike; env?: NodeJS.ProcessEnv; notify?: () => void } = {},
): Promise<{ projects: number; integrations: number; errors: string[] }> {
  const rows = await db.rows<Row>(
    `select id, project_id from project_integrations
      where provider = 'github' and enabled = true
      order by created_at asc`,
  );
  const projects = new Set<string>();
  const errors: string[] = [];
  let integrations = 0;
  for (const row of rows) {
    try {
      await syncGithubIntegration(db, String(row.id), {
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
    }
  }
  if (integrations > 0) options.notify?.();
  return { projects: projects.size, integrations, errors };
}

/* ------------------------------------------------------------------ */
/* Claiming / assignment                                               */
/* ------------------------------------------------------------------ */

export interface GithubClaimResult {
  ok: boolean;
  claimed: boolean;
  required: boolean;
  assignee: GithubUser | null;
  integrationId: string | null;
  error: string | null;
}

/**
 * Claim an issue by assigning it before work starts.
 *
 * GitHub assignment is by login, and the token may only assign users who can be
 * assigned in the repository. A local card with no issue is a no-op; a
 * GitHub-backed card whose claim fails is reported so the command path can
 * refuse to start work.
 */
export async function claimGithubTask(
  db: Db,
  taskId: string,
  options: { fetchImpl?: GithubFetchLike; env?: NodeJS.ProcessEnv; notify?: () => void } = {},
): Promise<GithubClaimResult> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [taskId]);
  if (!task) {
    return {
      ok: false,
      claimed: false,
      required: false,
      assignee: null,
      integrationId: null,
      error: "Unknown planning task",
    };
  }
  if (task.external_source !== "github" || !task.external_id) {
    return {
      ok: true,
      claimed: false,
      required: false,
      assignee: null,
      integrationId: null,
      error: null,
    };
  }
  const integration = await db.one<Row>(
    `select * from project_integrations
      where project_id = $1 and provider = 'github' and enabled = true
      order by created_at asc limit 1`,
    [String(task.project_id)],
  );
  if (!integration) {
    return {
      ok: true,
      claimed: false,
      required: false,
      assignee: null,
      integrationId: null,
      error:
        "This issue has no enabled GitHub Issues connection; work can still start, but it was not claimed in GitHub.",
    };
  }
  const config = parseGithubConfig(integration.config, options.env);
  if (!config.token || !config.owner || !config.repo) {
    return {
      ok: false,
      claimed: false,
      required: true,
      assignee: null,
      integrationId: String(integration.id),
      error: "GitHub Issues is not configured for this project; the issue could not be claimed.",
    };
  }
  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as unknown as GithubFetchLike | undefined);
  if (!fetchImpl) {
    return {
      ok: false,
      claimed: false,
      required: true,
      assignee: null,
      integrationId: String(integration.id),
      error: "No fetch implementation is available to claim the GitHub issue.",
    };
  }
  const client = createGithubClient(config, fetchImpl);
  const identifierNumber = /#(\d+)\s*$/.exec(String(task.external_identifier ?? ""))?.[1];
  const issueNumber = Number(task.external_number ?? identifierNumber ?? 0);
  if (!Number.isFinite(issueNumber) || issueNumber <= 0) {
    return {
      ok: false,
      claimed: false,
      required: true,
      assignee: null,
      integrationId: String(integration.id),
      error: "The GitHub issue number is missing from this task; re-sync the connection before starting work.",
    };
  }
  try {
    const login = config.assigneeLogin ?? (await client.viewer()).login;
    if (!login) throw new Error("GitHub did not return a login to claim the issue with");
    const issue = await client.claimIssue(issueNumber, login);
    const assignee = issue.assignee ?? {
      id: login,
      login,
      name: login,
      email: null,
    };
    const snapshot = parseJson(task.sync_state) as SyncSnapshot;
    const next: SyncSnapshot = {
      ...snapshot,
      provider: "github",
      local: {
        title: String(task.title ?? ""),
        objective: String(task.objective ?? ""),
        status: task.status as ProjectTaskStatus,
        assigneeId: assignee.id,
      },
      remote: {
        ...(snapshot.remote ?? {
          title: issue.title,
          description: issue.body ?? "",
          state: issue.state,
          stateReason: issue.stateReason,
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
        assignee.name ?? assignee.login,
        assignee.email,
        JSON.stringify({ provider: "github", claimedAt: new Date().toISOString() }),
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
      error: `Could not claim the GitHub issue: ${message}`,
    };
  }
}

/** Map a stored integration row to the browser-safe view. */
export function mapGithubIntegration(row: Row) {
  return mapProjectIntegrationView(row, githubIntegrationDriver);
}
