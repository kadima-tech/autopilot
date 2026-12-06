/**
 * Continuous-integration state, read through a provider.
 *
 * A forge that can report CI implements `CiSource` on its `RepoProvider`
 * (`ci`). The control plane and every client read it through the registry and
 * never branch on a provider's name, so a new CI system adds an implementation,
 * not a second layout. Everything here is read-only: nothing re-runs, cancels
 * or merges.
 */

export type CiCheckStatus = "passed" | "failed" | "running" | "pending" | "cancelled" | "skipped";

export interface CiCheck {
  name: string;
  status: CiCheckStatus;
  /** When the check started; null while it is queued. */
  startedAt: string | null;
  /** How long it ran, or has run so far; null when the provider does not say. */
  durationSeconds: number | null;
  /** The provider's id for the run. Null when there is nothing to open. */
  runId: string | null;
  /** The run on the provider's own site. */
  url: string | null;
}

/** The checks of one commit: the head of a repository's default branch. */
export interface CiScope {
  branch: string;
  sha: string;
  status: CiCheckStatus;
  checks: CiCheck[];
}

/** One CI run (a workflow run, a pipeline) of a branch or of its change request. */
export interface CiRun {
  /** The provider's id for the run, used to open it. */
  id: string;
  /** The workflow or pipeline name. */
  name: string;
  /** The number the provider shows for it ("#582"); null when it has none. */
  number: number | null;
  sha: string;
  status: CiCheckStatus;
  /** The provider's own conclusion word ("timed_out", "failure"); null while it runs. */
  conclusion: string | null;
  startedAt: string | null;
  /** How long it ran, or has run so far; null when the provider does not say. */
  durationSeconds: number | null;
  url: string | null;
  /** What started it: a push to the branch, or its change request. */
  trigger: "branch" | "change";
}

/** Whether a job's log is shown, or why not: it expired, reading it is not permitted, or the provider gave none. */
export type CiLogState = "ok" | "expired" | "denied" | "missing";

export interface CiStep {
  name: string;
  status: CiCheckStatus;
  conclusion: string | null;
  startedAt: string | null;
  completedAt: string | null;
}

/** One job of a run, with its steps (when the provider has them) and its log. */
export interface CiJob {
  id: string;
  name: string;
  status: CiCheckStatus;
  conclusion: string | null;
  startedAt: string | null;
  completedAt: string | null;
  url: string | null;
  steps: CiStep[];
  log: string | null;
  logState: CiLogState;
}

export interface CiRunDetail {
  run: CiRun;
  jobs: CiJob[];
}

/** A provider a repository's CI can be assigned to. */
export interface CiProviderChoice {
  id: string;
  label: string;
  /** What the target is called there and a starting value (the repository's own slug). */
  defaultTarget: string;
}

/** Why there are no results, or `ok`. Results are never carried alongside a failure. */
export type CiState = "ok" | "unconfigured" | "connection_required" | "denied" | "error";

interface CiSourceView {
  provider: string;
  label: string;
  target: string;
  assigned: boolean;
}

interface CiBase {
  state: CiState;
  repository: string;
  /** Where the code is hosted, independent of where CI runs. */
  host: string | null;
  source: CiSourceView | null;
  /** When the provider last answered; null when it did not. */
  verifiedAt: string | null;
  message: string | null;
}

/**
 * A workstream's CI (`GET /api/workstreams/:id/ci`, served by the Rust
 * server's `repository_ci.rs`): the runs of the branch it builds against and
 * of its change request. Never the default branch's.
 */
export interface BranchCiView extends CiBase {
  providers: CiProviderChoice[];
  branch: string;
  /** The change request the runs include, when the workstream has one. */
  change: number | null;
  /**
   * The commits whose runs were looked up by commit, not taken from the
   * branch's history: the head the workstream pushed and its change
   * request's head. Every run of these is in `runs`.
   */
  commits: string[];
  runs: CiRun[];
}

/** One repository's default-branch CI, for the project that owns it (`GET /api/projects/:id/ci`). */
export interface DefaultBranchCiView extends CiBase {
  repositoryId: string;
  branch: string;
  scope: CiScope | null;
}

/** Why a provider could not answer, so a client says so instead of showing stale or empty results. */
export type CiFailure = "no_connection" | "denied" | "refused";

export class CiError extends Error {
  constructor(
    readonly failure: CiFailure,
    message: string,
  ) {
    super(message);
    this.name = "CiError";
  }
}

export interface CiSource {
  /** Where a repository's CI lives on this provider when none is assigned: its own slug, say. */
  defaultTarget?(repoSlug: string): string;
  /** The checks of the default branch's head commit. Throws `CiError`. */
  head(target: string, defaultBranch: string): Promise<CiScope>;
  /**
   * The newest runs of a branch, and of its change request when `change` names one, newest
   * first: a window of history, so it may stop short of a commit. Throws `CiError`.
   */
  runs(target: string, branch: string, change: number | null): Promise<CiRun[]>;
  /**
   * Every run of one commit, however it was started and whichever branch it was filed under:
   * what a commit's CI is looked up by, never inferred from a window. Throws `CiError`.
   */
  commitRuns(target: string, sha: string): Promise<CiRun[]>;
  /** One run's jobs, steps and logs. A log that cannot be read says why in its `logState`. Throws `CiError`. */
  run(target: string, runId: string): Promise<CiRunDetail>;
}

/** How many runs of a branch's history are listed: enough to see what changed, few enough to read at a glance. */
export const BRANCH_RUNS = 20;
/** The largest page a provider is asked for when every run of a commit is read. */
export const COMMIT_RUNS_PAGE = 100;
/** Pages read for one commit before giving up; a commit with more runs than this is not a real case. */
export const COMMIT_RUNS_PAGES = 10;
/** Jobs of one run whose logs are read; a larger run's other jobs say their log was not read. */
export const RUN_LOG_JOBS = 30;

/** Newest-relevant status of a set: any failure fails it, then running, then pending. */
export function rollupStatus(checks: Array<{ status: CiCheckStatus }>): CiCheckStatus {
  const has = (status: CiCheckStatus) => checks.some((check) => check.status === status);
  if (has("failed")) return "failed";
  if (has("running")) return "running";
  if (has("pending")) return "pending";
  if (checks.length === 0) return "skipped";
  if (has("passed")) return "passed";
  return has("cancelled") ? "cancelled" : "skipped";
}

/** Seconds between two ISO times, or null when either is missing or not a time. */
export function secondsBetween(start: string | null | undefined, end: string | null | undefined): number | null {
  if (!start || !end) return null;
  const from = Date.parse(start);
  const to = Date.parse(end);
  return Number.isFinite(from) && Number.isFinite(to) && to >= from ? Math.round((to - from) / 1000) : null;
}

/** Seconds a run has taken: a finished one from start to end, a running one from start to `now`. */
export function runSeconds(status: CiCheckStatus, start: string | null | undefined, end: string | null | undefined, now = Date.now()): number | null {
  if (!start) return null;
  if (status === "running") {
    const from = Date.parse(start);
    return Number.isFinite(from) ? Math.max(0, Math.round((now - from) / 1000)) : null;
  }
  return secondsBetween(start, end);
}

/** Turns a provider's HTTP refusal into the failure a client can name. */
export function ciFailureForStatus(status: number): CiFailure {
  if (status === 401) return "no_connection";
  if (status === 403 || status === 404) return "denied";
  return "refused";
}

/** A job log's state from the provider's HTTP answer: 410 expired, 401/403 not permitted, anything else absent. */
export function logStateForStatus(status: number): CiLogState {
  if (status === 410) return "expired";
  if (status === 401 || status === 403) return "denied";
  return "missing";
}

/** A status that will not change: the run finished. */
export function isFinal(status: CiCheckStatus): boolean {
  return status !== "running" && status !== "pending";
}

/**
 * Several reads of runs as one list: each run once (the first list that has it wins),
 * newest first, at most `limit`.
 */
export function mergeRuns(lists: CiRun[][], limit = Infinity): CiRun[] {
  const seen = new Map<string, CiRun>();
  for (const run of lists.flat()) if (!seen.has(run.id)) seen.set(run.id, run);
  const started = (run: CiRun) => {
    const at = Date.parse(run.startedAt ?? "");
    return Number.isFinite(at) ? at : 0;
  };
  return [...seen.values()].sort((a, b) => started(b) - started(a) || Number(b.id) - Number(a.id)).slice(0, limit);
}

/**
 * Reads pages until the provider's count is reached or a page comes back short, so a
 * commit's runs are all read rather than the first page of them.
 */
export async function readAllPages<T>(page: (n: number) => Promise<{ items: T[]; total: number | null }>): Promise<T[]> {
  const all: T[] = [];
  for (let n = 1; n <= COMMIT_RUNS_PAGES; n += 1) {
    const { items, total } = await page(n);
    all.push(...items);
    if (items.length < COMMIT_RUNS_PAGE || (total != null && all.length >= total)) break;
  }
  return all;
}

/** The runs of the newest commit a branch has runs for, rolled up: what the branch's CI says now. */
export function latestCommitRuns(runs: CiRun[]): CiRun[] {
  const sha = runs[0]?.sha;
  return sha ? runs.filter((run) => run.sha === sha) : [];
}
