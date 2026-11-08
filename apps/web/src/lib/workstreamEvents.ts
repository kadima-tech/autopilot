import type { StoredEvent } from "@autopilot/contracts";

/**
 * Events per workstream page. A page is deliberately small: the activity panel
 * opens at the newest events, and older history is fetched only when the user
 * scrolls up or asks for it.
 */
export const WORKSTREAM_EVENT_PAGE_SIZE = 500;

export interface WorkstreamEventPage {
  /** Oldest first, ready to prepend to the events already loaded. */
  events: StoredEvent[];
  /** True when events older than `events[0]` still exist on the server. */
  hasMore: boolean;
}

export interface WorkstreamEventQuery {
  /** Exclusive upper bound: fetch events older than this seq. */
  before?: number;
  limit?: number;
}

export function workstreamEventsUrl(workstreamId: string, query: WorkstreamEventQuery = {}): string {
  const params = new URLSearchParams();
  params.set("limit", String(query.limit ?? WORKSTREAM_EVENT_PAGE_SIZE));
  if (query.before !== undefined) params.set("before", String(query.before));
  return `/api/workstreams/${encodeURIComponent(workstreamId)}/events?${params.toString()}`;
}

export async function fetchWorkstreamEventPage(
  workstreamId: string,
  query: WorkstreamEventQuery = {},
): Promise<WorkstreamEventPage> {
  const res = await fetch(workstreamEventsUrl(workstreamId, query));
  if (!res.ok) throw new Error(`Could not load events (HTTP ${res.status})`);
  const data = (await res.json()) as { events?: unknown; hasMore?: unknown };
  return {
    events: Array.isArray(data.events) ? (data.events as StoredEvent[]) : [],
    hasMore: data.hasMore === true,
  };
}

/**
 * Add an older page without duplicating events the live tail already holds.
 * The newer copy wins, matching `mergeWorkstreamEvents`.
 */
export function prependOlderEvents(current: StoredEvent[], older: StoredEvent[]): StoredEvent[] {
  if (older.length === 0) return current;
  const bySeq = new Map<number, StoredEvent>();
  for (const event of older) bySeq.set(event.seq, event);
  for (const event of current) bySeq.set(event.seq, event);
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
}
