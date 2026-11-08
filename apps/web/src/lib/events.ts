import type { StoredEvent } from "@autopilot/contracts";

/**
 * Merge a workstream's fetched history with whatever the live stream still holds.
 *
 * The live event log is a bounded global tail: with many workstreams a quiet or
 * older one falls out of it entirely, which is why an activity panel could sit
 * on "Waiting for the first event…" for a workstream that plainly has history.
 * The panel therefore asks the API for that workstream's events and merges them
 * here, newest value per seq, ordered for the timeline.
 */
export function mergeWorkstreamEvents(
  history: StoredEvent[],
  live: StoredEvent[],
  workstreamId: string | null,
): StoredEvent[] {
  if (!workstreamId) return [];
  const bySeq = new Map<number, StoredEvent>();
  for (const event of history) {
    if (event.workstreamId === workstreamId) bySeq.set(event.seq, event);
  }
  // Live wins on conflict: it is the same record, and the stream may be fresher.
  for (const event of live) {
    if (event.workstreamId === workstreamId) bySeq.set(event.seq, event);
  }
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
}
