import { unchangedLocalGuard, type TrackerDriver } from "../../apps/plugin-host/src/domain/trackers";
import type { ProjectTaskStatus } from "@autopilot/contracts";
import type { Db } from "../../apps/plugin-host/src/db";
import { deliveryClosingPhrase } from "../../apps/plugin-host/src/domain/delivery";
import {
  GITHUB_API_URL,
  GITHUB_SHARED_CREDENTIAL_MARKER,
  githubApiBaseUrl,
  hasOwnGithubToken,
  loadGithubAccount,
  patchGithubAccount,
  withGithubAccount,
} from "./github-account";
import { missingGithubOAuthScopes, parseGithubOAuthSettings } from "./github-oauth-settings";
import { bugReportStoreFromEnv, bugReportStoreImageRequest } from "./bug-report-store";
import { newId } from "../../apps/plugin-host/src/domain/ids";
import {
  mapProjectIntegrationView,
  markIntegrationStatus,
  parseJson,
  publishIntegrationViews,
  type ProjectIntegrationDriver,
} from "../../apps/plugin-host/src/domain/project-integrations";
import { slugify } from "../../apps/plugin-host/src/domain/slug";
import {
  downloadTicketImages,
  ticketImageReferences,
  type TicketImage,
  type TicketImageFetch,
} from "../../apps/plugin-host/src/domain/ticket-images";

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
  /**
   * Scopes Autopilot requests that this OAuth connection was not granted
   * (it was authorized before they were requested). Reconnecting adds them.
   */
  oauthMissingScopes: string[];
  oauthConnectedAt: string | null;
  /** When the current OAuth access token expires; null for non-expiring tokens. */
  oauthExpiresAt: string | null;
  /** Secret: used to renew an expiring token. Never sent to the browser. */
  refreshToken: string | null;
  oauthRefreshTokenExpiresAt: string | null;
  /**
   * True when the token is the install's shared GitHub account rather than
   * one saved on this project (see `github-account.ts`).
   */
  sharedCredential: boolean;
}

export { GITHUB_API_URL } from "./github-account";
export const GITHUB_DEFAULT_MAX_ISSUES = 1_000;
export const GITHUB_MAX_ISSUES = 5_000;
const GITHUB_PAGE_SIZE = 100;
/** Refresh a little before the token actually expires. */
const GITHUB_TOKEN_REFRESH_SKEW_MS = 60_000;

/**
 * Never put a credential into a user-visible message, even if GitHub (or a
 * proxy in front of it) echoes one back. The UI, logs and stored status all
 * read these messages.
 */
const SECRET_TOKEN_PATTERN =
  /\b(?:gh[pousr]_[A-Za-z0-9_]{8,}|github_pat_[A-Za-z0-9_]+|Bearer\s+[A-Za-z0-9._-]+)\b/gi;

export function redactGithubSecrets(value: string): string {
  return value.replace(SECRET_TOKEN_PATTERN, "[redacted]");
}

/** A credential GitHub no longer accepts; only a reconnect (or refresh) fixes it. */
export class GithubAuthError extends Error {
  readonly code = "needs_reauthorization";
  constructor(message: string) {
    super(message);
    this.name = "GithubAuthError";
  }
}

export function isGithubAuthError(err: unknown): err is GithubAuthError {
  return (
    err instanceof GithubAuthError ||
    (typeof err === "object" && err !== null && (err as { code?: unknown }).code === "needs_reauthorization")
  );
}

const AUTH_FAILURE_PATTERN =
  /bad credentials|rejected the credential|\b401\b|unauthorized|token (?:has )?(?:expired|been revoked)|resource not accessible|insufficient (?:scope|permission)|saml|sso/i;

/** A secret-free, actionable message for a rejected credential. */
export function githubReauthorizationMessage(detail?: string | null): string {
  const clean = redactGithubSecrets(String(detail ?? "").trim())
    .replace(/\s+/g, " ")
    .slice(0, 240);
  const reason = clean ? ` (${clean})` : "";
  return `GitHub rejected the saved credential${reason}. Reconnect GitHub to authorize this project again.`;
}

/** True when the stored OAuth access token is at or near its recorded expiry. */
function githubTokenExpiresSoon(config: GithubConfig, now = Date.now()): boolean {
  if (!config.oauthExpiresAt) return false;
  const expiresAt = Date.parse(config.oauthExpiresAt);
  return Number.isFinite(expiresAt) && expiresAt <= now + GITHUB_TOKEN_REFRESH_SKEW_MS;
}

/** True when the stored refresh token (if any) can still be exchanged. */
function githubRefreshTokenUsable(config: GithubConfig, now = Date.now()): boolean {
  if (!config.refreshToken) return false;
  if (!config.oauthRefreshTokenExpiresAt) return true;
  const expiresAt = Date.parse(config.oauthRefreshTokenExpiresAt);
  return !Number.isFinite(expiresAt) || expiresAt > now;
}

/**
 * The reason a stored token can no longer authenticate, or null when it can.
 * An expired token with a usable refresh token is not a reauthorization case:
 * `resolveGithubCredential` renews it before the next request.
 */
function githubCredentialExpiry(config: GithubConfig, now = Date.now()): string | null {
  if (!githubTokenExpiresSoon(config, now)) return null;
  if (githubRefreshTokenUsable(config, now)) return null;
  return "The GitHub authorization has expired. Reconnect GitHub to authorize this project again.";
}

/** When `githubCredentialExpiry` starts answering, with nothing written: the token's expiry, once no refresh token can renew it. */
function githubAuthChangesAt(config: GithubConfig): number | null {
  if (!config.token || !config.oauthExpiresAt) return null;
  const expiresAt = Date.parse(config.oauthExpiresAt);
  if (!Number.isFinite(expiresAt)) return null;
  const expiring = expiresAt - GITHUB_TOKEN_REFRESH_SKEW_MS;
  if (!config.refreshToken) return expiring;
  if (!config.oauthRefreshTokenExpiresAt) return null;
  const refreshExpiresAt = Date.parse(config.oauthRefreshTokenExpiresAt);
  return Number.isFinite(refreshExpiresAt) ? Math.max(expiring, refreshExpiresAt) : null;
}

function mapGithubAuth(
  config: GithubConfig,
  status: {
    state: "idle" | "ok" | "error" | "syncing";
    message: string | null;
    auth: "connected" | "needs_reauth" | "disconnected" | null;
    authMessage: string | null;
  },
  now = Date.now(),
): {
  state: "connected" | "needs_reauth" | "disconnected";
  message: string | null;
  reconnectable: boolean;
} {
  if (!config.token) {
    return { state: "disconnected", message: null, reconnectable: config.oauthAvailable };
  }
  const expiry = githubCredentialExpiry(config, now);
  if (expiry) {
    return { state: "needs_reauth", message: expiry, reconnectable: config.oauthAvailable };
  }
  if (status.auth === "needs_reauth") {
    return {
      state: "needs_reauth",
      message: status.authMessage ?? githubReauthorizationMessage("the saved credential was rejected"),
      reconnectable: config.oauthAvailable,
    };
  }
  // Rows written before the explicit auth state existed still carry the generic
  // "Bad credentials" sync error; treat that as repairable rather than healthy.
  if (status.state === "error" && status.message && AUTH_FAILURE_PATTERN.test(status.message)) {
    return {
      state: "needs_reauth",
      message: githubReauthorizationMessage(status.message),
      reconnectable: config.oauthAvailable,
    };
  }
  return { state: "connected", message: null, reconnectable: false };
}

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
/** Autopilot's own repository: where bug reports are filed and the app's builds are published. */
export const AUTOPILOT_REPOSITORY = "kadima-tech/autopilot";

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
  const oauthScopes = Array.isArray(raw.oauthScopes)
    ? raw.oauthScopes.filter((scope: unknown): scope is string => typeof scope === "string")
    : [];
  const maxIssues =
    Number.isFinite(requestedMax) && requestedMax > 0
      ? Math.min(GITHUB_MAX_ISSUES, Math.max(1, Math.floor(requestedMax)))
      : GITHUB_DEFAULT_MAX_ISSUES;
  return {
    token: text(raw.token) || text(env.GITHUB_TOKEN),
    owner,
    repo,
    apiBaseUrl: githubApiBaseUrl(raw),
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
    oauthScopes,
    oauthMissingScopes: missingGithubOAuthScopes(oauthScopes, env),
    oauthConnectedAt: text(raw.oauthConnectedAt) || null,
    oauthExpiresAt: text(raw.oauthExpiresAt) || null,
    refreshToken: text(raw.oauthRefreshToken) || null,
    oauthRefreshTokenExpiresAt: text(raw.oauthRefreshTokenExpiresAt) || null,
    sharedCredential: raw[GITHUB_SHARED_CREDENTIAL_MARKER] === true,
  };
}

/** The issue a GitHub-backed planning task carries, from the fields the sync writes. */
export function githubIssueForTask(task: Record<string, any>): GithubIssueRef | null {
  const metadata = parseJson(task?.external_metadata) as Record<string, any>;
  const repository =
    metadata.repository && typeof metadata.repository === "object" ? (metadata.repository as Record<string, any>) : {};
  const match = /^([^/]+)\/([^#]+)#(\d+)$/.exec(String(task?.external_identifier ?? "").trim());
  const owner = String(repository.owner ?? metadata.owner ?? match?.[1] ?? "").trim();
  const repo = String(repository.repo ?? metadata.repo ?? match?.[2] ?? "").trim();
  const number = Number(task?.external_number ?? metadata.number ?? match?.[3] ?? 0);
  if (!owner || !repo || !Number.isFinite(number) || number <= 0) return null;
  return { owner, repo, number };
}

export const githubIntegrationDriver: TrackerDriver<GithubConfig> = {
  provider: "github",
  label: "GitHub Issues",
  ticketNoun: "The GitHub issue",
  autoStart: (config) => config.autoStart !== false,
  syncProject: (db, projectId, options) => syncGithubProject(db, projectId, options),
  syncAll: (db, options) => syncAllGithubIntegrations(db, options),
  claim: (db, taskId, options) => claimGithubTask(db, taskId, options),
  ticketImages: (db, task, markdown, options) => githubTicketImages(db, task, markdown, options),
  ticket(task, repositorySlug) {
    if (String(task?.external_source ?? "") !== "github") return null;
    const issue = githubIssueForTask(task);
    if (!issue) return null;
    const repository = `${issue.owner}/${issue.repo}`;
    // A same-repository issue stays `#42`; a cross-repository one is fully
    // qualified so the link still resolves.
    const sameRepository = String(repositorySlug ?? "").trim().toLowerCase() === repository.toLowerCase();
    const reference = sameRepository ? `#${issue.number}` : `${repository}#${issue.number}`;
    const url = typeof task?.external_url === "string" && task.external_url.trim() ? task.external_url.trim() : null;
    return {
      provider: "github",
      reference,
      key: `#${issue.number}`,
      url,
      repository,
      closes: `Closes ${reference}`,
      partOf: `Part of ${reference}`,
    };
  },
  // The issue number is part of the branch and the workstream row so a pull
  // request can be paired back to its issue.
  workLink(task, title, workstreamId) {
    const issue = githubIssueForTask(task);
    if (!issue) return null;
    return {
      branch: githubIssueBranch(title, workstreamId, issue),
      externalId: `${issue.owner}/${issue.repo}#${issue.number}`,
    };
  },
  parseConfig: parseGithubConfig,
  configured: (config) => Boolean(config.token && config.owner && config.repo),
  publicConfig: (config) => ({
    hasToken: Boolean(config.token),
    hasRefreshToken: Boolean(config.refreshToken),
    tokenSource: config.oauthConnectedAt ? "oauth" : config.token ? "token" : null,
    oauthLogin: config.oauthLogin,
    oauthScopes: config.oauthScopes,
    oauthMissingScopes: config.oauthMissingScopes,
    oauthConnectedAt: config.oauthConnectedAt,
    oauthExpiresAt: config.oauthExpiresAt,
    oauthAvailable: config.oauthAvailable,
    sharedCredential: config.sharedCredential,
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
  auth: mapGithubAuth,
  authChangesAt: githubAuthChangesAt,
  withSharedCredential: async (db, row) => {
    const raw = parseJson(row.config) as Record<string, unknown>;
    if (hasOwnGithubToken(raw)) return row;
    const account = await loadGithubAccount(db, githubApiBaseUrl(raw));
    return account ? { ...row, config: withGithubAccount(raw, account) } : row;
  },
};

/** The project's first enabled GitHub Issues connection: the one that owns its issues. */
async function githubIntegrationForProject(db: Db, projectId: string): Promise<Row | null> {
  return db.one<Row>(
    `select * from project_integrations
      where project_id = $1 and provider = 'github' and enabled = true
      order by created_at asc limit 1`,
    [projectId],
  );
}

/** The web host that goes with an API base (`https://github.com`, or the GitHub Enterprise host). */
export function githubWebBase(apiBaseUrl: string): string {
  const base = apiBaseUrl.replace(/\/+$/, "");
  if (base === GITHUB_API_URL) return "https://github.com";
  return base.replace(/\/api\/v3$/, "");
}

/**
 * How to download an image an issue links to, with the connection's token.
 *
 * A file in a repository (`…/blob/<ref>/<path>?raw=true`, or
 * `raw.githubusercontent.com`) goes through the
 * contents API: the web URLs do not accept a token, and the repository is
 * often private. An issue upload (`/user-attachments/…`) is fetched with the
 * token directly. The token is never sent to a host outside GitHub; other
 * links return null.
 */
export function githubImageRequest(
  rawUrl: string,
  config: Pick<GithubConfig, "token" | "apiBaseUrl">,
): { url: string; headers: Record<string, string> } | null {
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    return null;
  }
  const api = config.apiBaseUrl.replace(/\/+$/, "");
  const web = new URL(githubWebBase(api));
  const auth: Record<string, string> = config.token ? { authorization: `Bearer ${config.token}` } : {};
  const segments = url.pathname.split("/").filter(Boolean).map((segment) => decodeURIComponent(segment));
  const contents = (owner: string, repo: string, ref: string, filePath: string[]) => ({
    url: `${api}/repos/${encodeURIComponent(owner)}/${encodeURIComponent(repo)}/contents/${filePath
      .map(encodeURIComponent)
      .join("/")}?ref=${encodeURIComponent(ref)}`,
    headers: { ...auth, accept: "application/vnd.github.raw", "x-github-api-version": "2022-11-28" },
  });

  if (url.protocol === web.protocol && url.host === web.host) {
    const [owner, repo, kind, ref, ...filePath] = segments;
    if (owner && repo && ref && filePath.length && (kind === "blob" || kind === "raw")) {
      return contents(owner, repo, ref, filePath);
    }
    if (segments[0] === "user-attachments" || kind === "assets" || kind === "files") {
      return { url: url.href, headers: auth };
    }
    return null;
  }
  if (url.protocol === "https:" && web.host === "github.com" && url.host === "raw.githubusercontent.com") {
    const [owner, repo, ref, ...filePath] = segments;
    if (owner && repo && ref && filePath.length) return contents(owner, repo, ref, filePath);
    return null;
  }
  // GitHub's image hosts: signed URLs carry their own authorization.
  if (url.protocol === "https:" && web.host === "github.com" && url.host.endsWith(".githubusercontent.com")) {
    return { url: url.href, headers: {} };
  }
  return null;
}

/**
 * The images an issue's body embeds: GitHub-hosted ones with the project's
 * GitHub credential, a bug report's screenshot with the private store's read
 * key. Without a GitHub credential only the store's images are downloaded.
 */
export async function githubTicketImages(
  db: Db,
  task: Row,
  markdown: string,
  options: { fetchImpl?: TicketImageFetch; env?: NodeJS.ProcessEnv } = {},
): Promise<TicketImage[]> {
  if (!ticketImageReferences(markdown).length) return [];
  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as unknown as TicketImageFetch | undefined);
  if (!fetchImpl) return [];
  const store = bugReportStoreFromEnv(options.env);
  const integration = await githubIntegrationForProject(db, String(task.project_id));
  let config: GithubConfig | null = null;
  try {
    config = await resolveGithubCredential(db, integration, fetchImpl as unknown as GithubFetchLike, { env: options.env });
  } catch {
    config = null;
  }
  return downloadTicketImages(
    markdown,
    fetchImpl,
    (url) => (config ? githubImageRequest(url, config) : null) ?? bugReportStoreImageRequest(url, store),
  );
}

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
    const reasons = githubErrorReasons(payload);
    const message =
      typeof payload?.message === "string" && payload.message
        ? payload.message
        : `HTTP ${response.status}`;
    // A validation failure (name taken, plan limit) names its reason in
    // `errors`, not in `message`, which only says that validation failed.
    const detail = reasons.length ? `${message} (${reasons.join("; ")})` : message;
    const remaining = response.headers?.get("x-ratelimit-remaining");
    if ((response.status === 403 || response.status === 429) && remaining === "0") {
      const reset = response.headers?.get("x-ratelimit-reset");
      const when = reset ? new Date(Number(reset) * 1000).toISOString() : "later";
      throw new Error(`GitHub API rate limit reached; retry after ${when}`);
    }
    // A rejected credential, a revoked authorization or a missing scope is not
    // a sync bug: only the project owner can repair it by reconnecting. Throw a
    // distinct error so sync persists `needs_reauth` instead of a generic
    // failure that leaves the token in place forever.
    const scopeHint = response.headers?.get("x-accepted-oauth-scopes");
    if (
      response.status === 401 ||
      (response.status === 403 && (Boolean(scopeHint) || AUTH_FAILURE_PATTERN.test(detail)))
    ) {
      throw new GithubAuthError(githubReauthorizationMessage(detail));
    }
    throw new Error(`GitHub rejected the request: ${redactGithubSecrets(detail)}`);
  }
  return payload;
}

/** The reasons GitHub lists beside a validation failure's generic message. */
function githubErrorReasons(payload: any): string[] {
  if (!Array.isArray(payload?.errors)) return [];
  return payload.errors
    .map((entry: any) => (typeof entry === "string" ? entry : text(entry?.message)))
    .filter(Boolean);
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

/**
 * Create a repository under the connected account, or under an organization
 * the account can create repositories in. GitHub's own refusal (missing scope,
 * organization policy, name taken, plan limit) is thrown as it was given.
 * Nothing is committed to the new repository.
 */
export async function createGithubRepository(
  config: Pick<GithubConfig, "token" | "apiBaseUrl">,
  fetchImpl: GithubFetchLike,
  input: { owner?: string; name: string; visibility: "private" | "public"; description?: string },
): Promise<GithubRepositorySummary> {
  const owner = text(input.owner);
  let endpoint = "/user/repos";
  if (owner) {
    const viewer = await githubApiRequest(config, fetchImpl, "/user");
    if (text(viewer?.login).toLowerCase() !== owner.toLowerCase()) {
      endpoint = `/orgs/${encodeURIComponent(owner)}/repos`;
    }
  }
  const payload = await githubApiRequest(config, fetchImpl, endpoint, {
    method: "POST",
    body: {
      name: input.name,
      private: input.visibility === "private",
      auto_init: false,
      ...(input.description ? { description: input.description } : {}),
    },
  });
  const repository = mapGithubRepository(payload);
  if (!repository) throw new Error("GitHub created the repository but returned an unexpected answer");
  return repository;
}

/**
 * The accounts a repository can be created under: the connected login first,
 * then its organisations. Whether an organisation lets the account create one
 * is GitHub's answer at creation time.
 */
export async function listGithubRepositoryOwners(
  config: Pick<GithubConfig, "token" | "apiBaseUrl">,
  fetchImpl: GithubFetchLike,
): Promise<string[]> {
  const viewer = await githubApiRequest(config, fetchImpl, "/user");
  const organisations = await githubApiRequest(config, fetchImpl, "/user/orgs?per_page=100");
  const logins = [viewer, ...(Array.isArray(organisations) ? organisations : [])].map((node) => text(node?.login));
  return logins.filter((login, index) => login && logins.indexOf(login) === index);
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
/* Credential state and renewal                                        */
/* ------------------------------------------------------------------ */

/**
 * Persist the explicit "only the user can fix this" state.
 *
 * Written to the integration row (not process memory) so a restart still shows
 * needs-reauthorization instead of silently retrying a dead token.
 */
export async function markGithubNeedsReauthorization(
  db: Db,
  integrationId: string,
  message: string,
): Promise<void> {
  const safe = redactGithubSecrets(message);
  await markIntegrationStatus(db, integrationId, {
    state: "error",
    message: safe,
    auth: "needs_reauth",
    authMessage: safe,
  });
}

async function readGithubPayload(response: {
  json(): Promise<any>;
  text?(): Promise<string>;
}): Promise<any> {
  if (typeof response.text === "function") {
    const raw = await response.text().catch(() => "");
    if (!raw) return {};
    try {
      return JSON.parse(raw);
    } catch {
      return { message: raw.slice(0, 300) };
    }
  }
  return response.json().catch(() => ({}));
}

export interface RefreshedGithubToken {
  accessToken: string;
  refreshToken: string;
  scopes: string[];
  expiresAt: string | null;
  refreshTokenExpiresAt: string | null;
}

/**
 * Exchange a GitHub refresh token for a new user access token.
 *
 * Device-flow responses for GitHub Apps include `expires_in` and a
 * `refresh_token`; renewing them is the difference between an eight-hour
 * connection and one that keeps dying with "Bad credentials". A rejected
 * refresh token is an authorization error, not a transient failure.
 */
export async function refreshGithubOAuthAccessToken(
  config: GithubConfig,
  fetchImpl: GithubFetchLike,
  env: NodeJS.ProcessEnv = process.env,
  now = Date.now(),
): Promise<RefreshedGithubToken> {
  if (!config.refreshToken) {
    throw new GithubAuthError(
      "The GitHub authorization expired and cannot be renewed. Reconnect GitHub to authorize this project again.",
    );
  }
  const settings = parseGithubOAuthSettings(env, config.apiBaseUrl);
  let response;
  try {
    response = await fetchImpl(`${settings.baseUrl}/login/oauth/access_token`, {
      method: "POST",
      headers: {
        accept: "application/json",
        "content-type": "application/x-www-form-urlencoded",
      },
      body: new URLSearchParams({
        client_id: settings.clientId,
        grant_type: "refresh_token",
        refresh_token: config.refreshToken,
      }).toString(),
    });
  } catch (err) {
    throw new Error(
      `Could not reach GitHub to renew the authorization: ${
        err instanceof Error ? redactGithubSecrets(err.message) : "network error"
      }`,
    );
  }
  const payload = await readGithubPayload(response);
  const error = text(payload?.error);
  if (!response.ok || error || !text(payload?.access_token)) {
    const detail = text(payload?.error_description) || error || `HTTP ${response.status}`;
    if (
      ["bad_refresh_token", "invalid_grant", "expired_token", "access_denied"].includes(error) ||
      response.status === 401
    ) {
      throw new GithubAuthError(githubReauthorizationMessage(detail));
    }
    throw new Error(`GitHub could not renew the authorization: ${redactGithubSecrets(detail)}`);
  }
  const scopes = text(payload.scope)
    .split(/\s+/)
    .map((scope) => scope.trim())
    .filter(Boolean);
  const expiresIn = Number(payload.expires_in);
  const refreshExpiresIn = Number(payload.refresh_token_expires_in);
  return {
    accessToken: text(payload.access_token),
    refreshToken: text(payload.refresh_token) || config.refreshToken,
    scopes: scopes.length > 0 ? scopes : config.oauthScopes,
    expiresAt:
      Number.isFinite(expiresIn) && expiresIn > 0
        ? new Date(now + expiresIn * 1000).toISOString()
        : null,
    refreshTokenExpiresAt:
      Number.isFinite(refreshExpiresIn) && refreshExpiresIn > 0
        ? new Date(now + refreshExpiresIn * 1000).toISOString()
        : config.oauthRefreshTokenExpiresAt,
  };
}

/**
 * Return a config whose access token can be used right now.
 *
 * A token that expired cannot authenticate, so it is never reported connected
 * and never retried blindly: if a refresh token is available the credential is
 * renewed and persisted first; otherwise the connection becomes explicitly
 * `needs_reauth`.
 */
export async function resolveGithubCredential(
  db: Db,
  integration: Row | null,
  fetchImpl: GithubFetchLike,
  options: { env?: NodeJS.ProcessEnv; now?: number } = {},
): Promise<GithubConfig> {
  const now = options.now ?? Date.now();
  // A project without a token of its own authenticates as the install's shared
  // GitHub account; `null` means the project has no connection row yet.
  const raw = integration ? (parseJson(integration.config) as Record<string, unknown>) : {};
  const apiBaseUrl = githubApiBaseUrl(raw);
  const account = hasOwnGithubToken(raw) ? null : await loadGithubAccount(db, apiBaseUrl);
  const effective = withGithubAccount(raw, account);
  const config = parseGithubConfig(effective, options.env);
  if (!config.token || !githubTokenExpiresSoon(config, now)) return config;
  const markNeedsReauthorization = async (message: string) => {
    if (integration) await markGithubNeedsReauthorization(db, String(integration.id), message);
  };
  if (!githubRefreshTokenUsable(config, now)) {
    const message =
      "The GitHub authorization has expired. Reconnect GitHub to authorize this project again.";
    await markNeedsReauthorization(message);
    throw new GithubAuthError(message);
  }

  let refreshed: RefreshedGithubToken;
  try {
    refreshed = await refreshGithubOAuthAccessToken(config, fetchImpl, options.env, now);
  } catch (err) {
    // The stored token is already unusable, so a renewal failure must not leave
    // the connection looking healthy (or keep retrying the expired token).
    const detail = redactGithubSecrets(err instanceof Error ? err.message : String(err));
    const message = isGithubAuthError(err)
      ? err.message
      : `GitHub could not renew the authorization: ${detail} Reconnect GitHub to authorize this project again.`;
    await markNeedsReauthorization(message);
    throw new GithubAuthError(message);
  }
  const patch = {
    token: refreshed.accessToken,
    oauthRefreshToken: refreshed.refreshToken,
    oauthScopes: refreshed.scopes,
    oauthExpiresAt: refreshed.expiresAt,
    oauthRefreshTokenExpiresAt: refreshed.refreshTokenExpiresAt,
  };
  // Persist the renewal where the credential lives: refresh tokens rotate, so a
  // stale copy would be rejected on the next renewal.
  if (account) {
    await patchGithubAccount(db, apiBaseUrl, patch);
  }
  if (integration) {
    await db.rows(
      `update project_integrations
          set config = case when $3::boolean then config else config || $2::jsonb end,
              status = coalesce(status, '{}'::jsonb) ||
                       '{"auth":"connected","authMessage":null}'::jsonb,
              updated_at = now()
        where id = $1`,
      [String(integration.id), JSON.stringify(patch), Boolean(account)],
    );
    await publishIntegrationViews(db, { id: String(integration.id) });
  }
  return parseGithubConfig({ ...effective, ...patch }, options.env);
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
  const closing = `Closes ${sameRepository ? `#${issue.number}` : `${issue.owner}/${issue.repo}#${issue.number}`}`;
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

  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as unknown as GithubFetchLike | undefined);
  if (!fetchImpl) throw new Error("No fetch implementation is available to talk to GitHub");

  // Renew an expiring OAuth token first, or mark the row needs_reauth. This is
  // the only place the credential becomes usable, so every caller gets it.
  const config = await resolveGithubCredential(db, row, fetchImpl, { env: options.env });
  if (!config.token) {
    throw new Error(
      "GitHub Issues is not configured: connect the project with GitHub OAuth, or set GITHUB_TOKEN.",
    );
  }
  if (!config.owner || !config.repo) {
    throw new Error('GitHub Issues is not configured: add the repository as "owner/name".');
  }

  const client = createGithubClient(config, fetchImpl);
  const summary = emptySummary(integrationId, String(row.project_id));
  let authFailure: string | null = null;
  const noteAuthFailure = async (err: unknown): Promise<void> => {
    if (!isGithubAuthError(err)) return;
    authFailure = err.message;
    await markGithubNeedsReauthorization(db, integrationId, err.message);
  };

  const maxIssues = options.maxIssues ?? config.maxIssues;
  let issues: GithubIssue[];
  let truncated: boolean;
  try {
    ({ issues, truncated } = await client.issues({ max: maxIssues }));
  } catch (err) {
    await noteAuthFailure(err);
    throw err;
  }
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
        await noteAuthFailure(err);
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
        await noteAuthFailure(err);
        await recordSyncError(db, task.id, message);
      }
    }
  }

  const message = authFailure
    ? authFailure
    : summary.errors.length > 0
      ? redactGithubSecrets(summary.errors.slice(0, 3).join("; "))
      : null;
  await markIntegrationStatus(
    db,
    integrationId,
    {
      state: summary.errors.length > 0 ? "error" : "ok",
      message,
      stats: summarize(summary),
      auth: authFailure ? "needs_reauth" : "connected",
      authMessage: authFailure,
    },
    { lastSyncedAt: true },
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
      const message = redactGithubSecrets(err instanceof Error ? err.message : String(err));
      result.errors.push(message);
      await markIntegrationStatus(db, String(row.id), {
        state: "error",
        message,
        ...(isGithubAuthError(err)
          ? { auth: "needs_reauth" as const, authMessage: message }
          : {}),
      });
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
      const message = redactGithubSecrets(err instanceof Error ? err.message : String(err));
      errors.push(message);
      await markIntegrationStatus(db, String(row.id), {
        state: "error",
        message,
        ...(isGithubAuthError(err)
          ? { auth: "needs_reauth" as const, authMessage: message }
          : {}),
      });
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
  const integration = await githubIntegrationForProject(db, String(task.project_id));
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
  let config: GithubConfig;
  try {
    config = await resolveGithubCredential(db, integration, fetchImpl, { env: options.env });
  } catch (err) {
    const message = redactGithubSecrets(err instanceof Error ? err.message : String(err));
    if (isGithubAuthError(err)) {
      await markGithubNeedsReauthorization(db, String(integration.id), message);
    }
    return {
      ok: false,
      claimed: false,
      required: true,
      assignee: null,
      integrationId: String(integration.id),
      error: `Could not claim the GitHub issue: ${message}`,
    };
  }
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
    const message = redactGithubSecrets(err instanceof Error ? err.message : String(err));
    if (isGithubAuthError(err)) {
      await markGithubNeedsReauthorization(db, String(integration.id), message);
    }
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
