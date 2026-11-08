import type { ChangeRequestStatus, StoredEvent } from "@autopilot/contracts";

/** Page size for loading a workstream's event history (the API caps it at 2000). */
export const WORKSTREAM_EVENTS_PAGE = 2000;

export async function postCommand(type: string, payload: unknown): Promise<{ ok: boolean; result?: any; error?: string }> {
  const res = await fetch("/api/commands", {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-idempotency-key": crypto.randomUUID(),
    },
    body: JSON.stringify({ type, payload }),
  });
  const json = await res.json().catch(() => ({ ok: false, error: "invalid response" }));
  return json;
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

export async function fetchWorkstreamEvents(
  workstreamId: string,
  after = 0,
  limit = WORKSTREAM_EVENTS_PAGE,
): Promise<StoredEvent[]> {
  const res = await fetch(
    `/api/workstreams/${encodeURIComponent(workstreamId)}/events?after=${after}&limit=${limit}`,
  );
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const json = await res.json().catch(() => ({ events: [] }));
  return Array.isArray(json.events) ? (json.events as StoredEvent[]) : [];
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

export async function fetchDiff(runId: string): Promise<DiffPayload> {
  const res = await fetch(`/api/runs/${runId}/diff`);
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
