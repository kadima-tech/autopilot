import type { HarnessAllowanceKind, HarnessUsage, HarnessUsageWindow } from "@autopilot/contracts";
import { fetchJson as fetchJsonWithin, type FetchJsonResult } from "../util/http";
import { num, recordOf, text } from "../util/json";

/**
 * Shared pieces for a harness's usage probe: parsing helpers, the empty value,
 * and the provider fetch with the probe timeout. A harness module uses these;
 * nothing here knows any harness.
 */

const PROBE_TIMEOUT_MS = 6000;

export function arrayOf(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

export function bool(value: unknown): boolean {
  return value === true || value === "true";
}

export function percent(value: unknown): number | null {
  const n = num(value);
  if (n === null) return null;
  return Math.round(Math.min(100, Math.max(0, n)) * 10) / 10;
}

/** RFC3339 strings and unix seconds/ms are both accepted by the providers. */
export function iso(value: unknown): string | null {
  const numeric = num(value);
  if (numeric !== null) {
    const date = new Date(numeric > 1e12 ? numeric : numeric * 1000);
    return Number.isNaN(date.getTime()) ? null : date.toISOString();
  }
  const raw = text(value);
  if (!raw) return null;
  const date = new Date(raw);
  return Number.isNaN(date.getTime()) ? null : date.toISOString();
}

export function emptyUsage(detail: string, status: HarnessUsage["status"] = "unavailable"): HarnessUsage {
  return {
    status,
    allowance: "unknown",
    subscription: null,
    plan: null,
    windows: [],
    stale: false,
    detail,
    fetchedAt: null,
  };
}

export function allowanceOf(windows: HarnessUsageWindow[]): HarnessAllowanceKind {
  const metered = windows.filter((window) => window.usedPercent !== null);
  const short = metered.some(
    (window) => window.windowSeconds !== null && window.windowSeconds > 0 && window.windowSeconds <= 6 * 3600,
  );
  const weekly = metered.some(
    (window) => window.windowSeconds !== null && window.windowSeconds >= 6 * 86400,
  );
  if (short) return "windowed";
  if (weekly) return "weekly";
  if (windows.length > 0) return "total";
  return "unknown";
}

export function windowLabel(seconds: number | null): string {
  if (seconds === null) return "Usage window";
  if (seconds === 18000) return "5-hour window";
  if (seconds === 604800) return "Weekly";
  if (seconds === 3600) return "Hourly";
  if (seconds % 86400 === 0) return `${seconds / 86400}-day window`;
  return `${Math.round(seconds / 3600)}-hour window`;
}

export function percentWindow(
  key: string,
  label: string,
  value: unknown,
  seconds: number | null,
): HarnessUsageWindow | null {
  const row = recordOf(value);
  if (!row) return null;
  const used = percent(row.utilization ?? row.used_percent ?? row.usedPercent);
  if (used === null) return null;
  return {
    key,
    label,
    usedPercent: used,
    resetsAt: iso(row.resets_at ?? row.resetsAt ?? row.reset_at),
    windowSeconds: num(row.limit_window_seconds ?? row.window_seconds ?? row.windowSeconds) ?? seconds,
    remaining: null,
    limit: null,
    unit: null,
  };
}

export function usageError(name: string, result: FetchJsonResult): string {
  if (result.status === 401 || result.status === 403) {
    return `${name} sign-in is no longer valid — sign in again to restore usage.`;
  }
  if (result.status === 429) {
    return `${name} usage endpoint is rate limited${result.retryAfter ? ` — retry in ${result.retryAfter}s` : ""}.`;
  }
  return `${name} usage is unavailable: ${result.error ?? `HTTP ${result.status}`}.`;
}

export function fetchUsageJson(url: string, headers: Record<string, string>): Promise<FetchJsonResult> {
  return fetchJsonWithin(url, headers, { timeoutMs: PROBE_TIMEOUT_MS });
}


/** The response headers of one POST, for a provider that reports allowance in headers. */
export interface HeaderProbeResult {
  status: number;
  headers: Headers | null;
  error: string | null;
}

/** POST a small JSON body and keep only the status and headers. Never throws. */
export async function postForHeaders(
  url: string,
  headers: Record<string, string>,
  body: unknown,
): Promise<HeaderProbeResult> {
  try {
    const response = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...headers },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(PROBE_TIMEOUT_MS),
    });
    // Drain the body so the connection is released; its content is not needed.
    await response.text().catch(() => "");
    return { status: response.status, headers: response.headers, error: response.ok ? null : `HTTP ${response.status}` };
  } catch (err) {
    const timedOut = err instanceof Error && err.name === "TimeoutError";
    return { status: 0, headers: null, error: timedOut ? `request timed out after ${PROBE_TIMEOUT_MS}ms` : "network request failed" };
  }
}

export type { FetchJsonResult };
