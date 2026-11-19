/**
 * Continuous-integration state, read through a provider.
 *
 * A forge that can report CI implements `CiSource` on its `RepoProvider`
 * (`ci`). The control plane and every client read it through the registry and
 * never branch on a provider's name, so a new CI system adds an implementation,
 * not a second layout.
 */

export type CiCheckStatus = "passed" | "failed" | "running" | "pending" | "cancelled" | "skipped";

export interface CiCheck {
  name: string;
  status: CiCheckStatus;
  /** When the check started; null while it is queued. */
  startedAt: string | null;
  /** How long it ran, or has run so far; null when the provider does not say. */
  durationSeconds: number | null;
  /** The provider's id for the run, used to fetch logs. Null when there is nothing to open. */
  runId: string | null;
  /** The run on the provider's own site. */
  url: string | null;
}

/** The checks of one commit: the default branch's head, or an open change request's. */
export interface CiScope {
  kind: "default" | "change";
  /** The change request's number; absent for the default branch. */
  number?: number;
  /** What the provider calls it ("PR #397", "MR !5"); absent for the default branch. */
  reference?: string;
  title?: string;
  branch: string;
  sha: string;
  status: CiCheckStatus;
  checks: CiCheck[];
}

export interface CiSnapshot {
  scopes: CiScope[];
  /** Scopes the provider refused to read (no permission), by label; the rest are still shown. */
  denied: string[];
}

export interface CiRunLogs {
  text: string;
  url: string | null;
}

/** Why a provider could not answer, so a client says so instead of showing stale or empty results. */
export type CiFailure = "no_connection" | "denied" | "logs_denied" | "refused";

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
  /** The default branch and the open change requests' checks. Throws `CiError`. */
  snapshot(target: string, defaultBranch: string): Promise<CiSnapshot>;
  /** One run's log. Throws `CiError`. */
  logs(target: string, runId: string): Promise<CiRunLogs>;
}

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

/** Turns a provider's HTTP refusal into the failure a client can name. */
export function ciFailureForStatus(status: number): CiFailure {
  if (status === 401) return "no_connection";
  if (status === 403 || status === 404) return "denied";
  return "refused";
}
