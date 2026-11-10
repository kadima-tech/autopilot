import type {
  ChangeRequestStatus,
  DesignCapabilityView,
  DesignReviewSummary,
  DesignReviewView,
  TerminalView,
} from "@autopilot/contracts";
import type { TerminalSize } from "./terminal";

/** Stable URL for an image referenced by the event log. */
export function attachmentUrl(id: string): string {
  return `/api/attachments/${encodeURIComponent(id)}`;
}

/**
 * What to tell the user when a request never produced a usable answer.
 *
 * A dead control plane used to surface whatever the browser's fetch or JSON
 * parser said — WebKit's "The string did not match the expected pattern." for a
 * truncated body — which reads like a validation bug rather than "the server is
 * gone". The message is the product here: it has to name the actual situation.
 */
export function controlPlaneFailure(detail: { status?: number; unreachable?: boolean } = {}): string {
  if (detail.unreachable) {
    return "Autopilot's control plane is not responding. It may have crashed or be restarting — reconnecting automatically.";
  }
  if (detail.status && detail.status >= 500) {
    return `Autopilot's control plane failed while handling this request (HTTP ${detail.status}). Check the terminal for the server error.`;
  }
  return "Autopilot's control plane returned a response this app could not read.";
}

async function readJson<T>(res: Response): Promise<T | null> {
  // Read the body as text so a non-JSON error page (a proxy, a crash page) is
  // reported as such instead of as a parse exception.
  if (typeof (res as { text?: unknown }).text === "function") {
    const text = await res.text().catch(() => "");
    if (!text) return null;
    try {
      return JSON.parse(text) as T;
    } catch {
      return null;
    }
  }
  // Response-shaped stubs (tests) may only implement json().
  if (typeof (res as { json?: unknown }).json === "function") {
    return (await res.json().catch(() => null)) as T | null;
  }
  return null;
}

export async function postCommand(type: string, payload: unknown): Promise<{ ok: boolean; result?: any; error?: string }> {
  let res: Response;
  try {
    res = await fetch("/api/commands", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-idempotency-key": crypto.randomUUID(),
      },
      body: JSON.stringify({ type, payload }),
    });
  } catch {
    return { ok: false, error: controlPlaneFailure({ unreachable: true }) };
  }
  const json = await readJson<{ ok: boolean; result?: any; error?: string }>(res);
  if (!json) return { ok: false, error: controlPlaneFailure({ status: res.status }) };
  return json;
}

export interface GithubOAuthFlow {
  flowId: string;
  userCode: string;
  verificationUri: string;
  expiresAt: string;
  intervalSeconds: number;
}

export type GithubOAuthPoll =
  | { state: "pending"; intervalSeconds: number; expiresAt: string }
  | { state: "complete"; login: string | null; scopes: string[]; integration: unknown }
  | { state: "error"; error: string };

/** Start the server-side GitHub device flow for a project connection. */
export async function startGithubOAuth(
  projectId: string,
  body: { integrationId?: string; config?: Record<string, unknown> },
): Promise<{ ok: true; flow: GithubOAuthFlow } | { ok: false; error: string }> {
  try {
    const res = await fetch(
      `/api/projects/${encodeURIComponent(projectId)}/integrations/github/oauth/start`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      },
    );
    const json = await res.json().catch(() => ({}));
    if (!res.ok) {
      return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
    }
    if (!json.flowId || !json.userCode || !json.verificationUri) {
      return { ok: false, error: "GitHub OAuth returned an incomplete device flow." };
    }
    return {
      ok: true,
      flow: {
        flowId: String(json.flowId),
        userCode: String(json.userCode),
        verificationUri: String(json.verificationUri),
        expiresAt: String(json.expiresAt ?? ""),
        intervalSeconds: Number(json.intervalSeconds ?? 5),
      },
    };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/** Poll the server for approval of an OAuth device flow. */
export async function pollGithubOAuth(
  projectId: string,
  flowId: string,
): Promise<{ ok: true; poll: GithubOAuthPoll } | { ok: false; error: string }> {
  try {
    const res = await fetch(
      `/api/projects/${encodeURIComponent(projectId)}/integrations/github/oauth/${encodeURIComponent(
        flowId,
      )}/poll`,
      { method: "POST" },
    );
    const json = await res.json().catch(() => ({}));
    if (!res.ok) {
      return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
    }
    return { ok: true, poll: json as GithubOAuthPoll };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export interface GithubRepository {
  fullName: string;
  owner: string;
  name: string;
  private: boolean;
  defaultBranch: string | null;
  description: string | null;
  htmlUrl: string;
  pushedAt: string | null;
}

/** Whether this server has a GitHub OAuth App client id configured. */
export async function fetchGithubOAuthStatus(): Promise<{
  available: boolean;
  scope: string | null;
}> {
  try {
    const res = await fetch("/api/integrations/github/oauth/status");
    const json = await res.json().catch(() => ({}));
    return {
      available: json.available === true,
      scope: typeof json.scope === "string" ? json.scope : null,
    };
  } catch {
    return { available: false, scope: null };
  }
}

/**
 * Repositories the connected GitHub account can link. The server filters by
 * `query`, so the picker can search for accounts with many repositories.
 */
export async function fetchGithubRepositories(
  projectId: string,
  options: { integrationId?: string; query?: string } = {},
): Promise<
  | { ok: true; repositories: GithubRepository[]; truncated: boolean }
  | { ok: false; error: string }
> {
  const params = new URLSearchParams();
  if (options.integrationId) params.set("integrationId", options.integrationId);
  if (options.query?.trim()) params.set("query", options.query.trim());
  try {
    const res = await fetch(
      `/api/projects/${encodeURIComponent(projectId)}/integrations/github/repositories${
        params.size > 0 ? `?${params.toString()}` : ""
      }`,
    );
    const json = await res.json().catch(() => ({}));
    if (!res.ok) {
      return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
    }
    return {
      ok: true,
      repositories: Array.isArray(json.repositories) ? json.repositories : [],
      truncated: json.truncated === true,
    };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export async function fetchChangeRequest(
  workstreamId: string,
): Promise<{ ok: boolean; change?: ChangeRequestStatus; error?: string }> {
  try {
    const res = await fetch(`/api/workstreams/${workstreamId}/change`);
    const json = await res.json().catch(() => ({ error: "invalid response" }));
    return { ok: res.ok, change: json.change, error: json.error };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export interface DiffPayload {
  patch: string;
  files: number;
  additions: number;
  deletions: number;
  commits: Array<{ sha: string; subject: string }>;
  numstat?: Array<{ path: string; additions: number; deletions: number }>;
  base?: string;
  head?: string;
  note?: string;
}

/** The shells attached to a workstream's checkout. */
export async function fetchTerminals(
  workstreamId: string,
): Promise<{ ok: boolean; terminals: TerminalView[]; error?: string }> {
  try {
    const res = await fetch(`/api/workstreams/${workstreamId}/terminals`);
    const json = await res.json().catch(() => ({}));
    return {
      ok: res.ok,
      terminals: Array.isArray(json.terminals) ? (json.terminals as TerminalView[]) : [],
      error: typeof json.error === "string" ? json.error : undefined,
    };
  } catch (err) {
    return { ok: false, terminals: [], error: err instanceof Error ? err.message : String(err) };
  }
}

export async function createTerminal(
  workstreamId: string,
  size: TerminalSize,
): Promise<{ ok: boolean; terminal?: TerminalView; error?: string }> {
  try {
    const res = await fetch(`/api/workstreams/${workstreamId}/terminals`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(size),
    });
    const json = await res.json().catch(() => ({}));
    return {
      ok: res.ok,
      terminal: json.terminal as TerminalView | undefined,
      error: typeof json.error === "string" ? json.error : undefined,
    };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export async function deleteTerminal(id: string): Promise<{ ok: boolean; error?: string }> {
  try {
    const res = await fetch(`/api/terminals/${encodeURIComponent(id)}`, { method: "DELETE" });
    if (res.ok) return { ok: true };
    const json = await res.json().catch(() => ({}));
    return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/** Send a batch of keystrokes to a running terminal. */
export async function postTerminalInput(id: string, data: string): Promise<boolean> {
  if (!data) return true;
  try {
    const res = await fetch(`/api/terminals/${encodeURIComponent(id)}/input`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ data }),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function fetchDiff(runId: string): Promise<DiffPayload> {
  const res = await fetch(`/api/runs/${runId}/diff`);
  if (!res.ok) return { patch: "", files: 0, additions: 0, deletions: 0, commits: [] };
  return res.json();
}

/** The branch's changes when no Autopilot run exists yet (imported work). */
export async function fetchWorkstreamDiff(workstreamId: string): Promise<DiffPayload> {
  const res = await fetch(`/api/workstreams/${workstreamId}/diff`);
  if (!res.ok) return { patch: "", files: 0, additions: 0, deletions: 0, commits: [] };
  return res.json();
}

export interface UpdateCommit {
  sha: string;
  subject: string;
  date: string;
}

export interface UpdateStatus {
  behind: boolean;
  currentSha: string;
  remoteSha: string;
  commits: UpdateCommit[];
  error?: string;
  autoUpdate?: boolean;
  activeRuns?: number;
  waitingForRun?: boolean;
  applied?: boolean;
  autoUpdateError?: string;
}

export interface AppSettings {
  autoUpdate: boolean;
}

export async function fetchSettings(): Promise<AppSettings> {
  try {
    const res = await fetch("/api/settings");
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    const autoUpdate = data?.autoUpdate ?? data?.settings?.autoUpdate;
    return { autoUpdate: autoUpdate !== false };
  } catch {
    return { autoUpdate: true };
  }
}

export async function fetchUpdates(): Promise<UpdateStatus> {
  try {
    const res = await fetch("/api/updates");
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    return await res.json();
  } catch (err) {
    return {
      behind: false,
      currentSha: "",
      remoteSha: "",
      commits: [],
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export function relativeTime(iso: string): string {
  const then = new Date(iso).getTime();
  const diff = Date.now() - then;
  if (Number.isNaN(diff)) return "";
  const s = Math.round(diff / 1000);
  if (s < 5) return "just now";
  if (s < 60) return `${s}s ago`;
  const m = Math.round(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h}h ago`;
  return `${Math.round(h / 24)}d ago`;
}


export interface DesignCapabilityResponse {
  ok: boolean;
  capabilities?: DesignCapabilityView;
  error?: string;
}

/** Probe the project's configured harnesses for design mode/pack availability. */
export async function fetchDesignCapabilities(projectId: string): Promise<DesignCapabilityResponse> {
  try {
    const res = await fetch(`/api/design/capabilities?projectId=${encodeURIComponent(projectId)}`);
    const json = await res.json().catch(() => ({}));
    if (!res.ok) return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
    return { ok: true, capabilities: json.capabilities as DesignCapabilityView };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export async function fetchDesignReviews(
  filter: { projectId?: string; projectTaskId?: string },
): Promise<{ ok: boolean; reviews?: DesignReviewSummary[]; error?: string }> {
  const params = new URLSearchParams();
  if (filter.projectId) params.set("projectId", filter.projectId);
  if (filter.projectTaskId) params.set("projectTaskId", filter.projectTaskId);
  try {
    const res = await fetch(`/api/design/reviews?${params.toString()}`);
    const json = await res.json().catch(() => ({}));
    if (!res.ok) return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
    return { ok: true, reviews: Array.isArray(json.reviews) ? (json.reviews as DesignReviewSummary[]) : [] };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export async function fetchDesignReview(
  reviewId: string,
): Promise<{ ok: boolean; review?: DesignReviewView; error?: string }> {
  try {
    const res = await fetch(`/api/design/reviews/${encodeURIComponent(reviewId)}`);
    const json = await res.json().catch(() => ({}));
    if (!res.ok) return { ok: false, error: typeof json.error === "string" ? json.error : `HTTP ${res.status}` };
    return { ok: true, review: json.review as DesignReviewView };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}
