/**
 * How fresh what Autopilot knows about a workstream's repository is.
 *
 * Forge state (a change request's state and mergeability, the branch's CI)
 * reaches Autopilot by polling: `ChangeRequestSync` and `CiWatch` read it on
 * every pass and append an event only when the reading changed. The event log
 * therefore says what changed and when, but not when it was last confirmed,
 * and a read that keeps failing leaves the last value standing silently. This
 * table records every attempt, so a reader can tell "checked a minute ago"
 * from "last confirmed yesterday, the forge has refused since".
 */

import type { Db } from "../db";
import { toIso } from "../db";

type Row = Record<string, any>;

/** What was read: the linked change request, or the branch's CI. */
export type RepositoryReadingKind = "change_request" | "ci";

/**
 * A reading not confirmed for this long is stale. The pollers run every 30s
 * (change requests) and 60s (CI), so five minutes is several missed passes,
 * never one slow one.
 */
export const REPOSITORY_STALE_AFTER_MS = 5 * 60_000;

/** One kind of reading's freshness, as the PM and clients read it. */
export interface RepositoryReadingFreshness {
  /** When the forge last answered; null when it never has. */
  checkedAt: string | null;
  /** When it was last asked, whether or not it answered. */
  attemptedAt: string | null;
  /** Why the last attempt failed; null when it answered. */
  error: string | null;
  /** True when no answer is recent enough to rely on. */
  stale: boolean;
}

export type RepositoryFreshness = Partial<Record<RepositoryReadingKind, RepositoryReadingFreshness>>;

/**
 * Record one read of a workstream's forge state. `error` null means the forge
 * answered; a failure keeps the time of the last answer, so the age shows how
 * long the stored state has gone unconfirmed.
 */
export async function recordRepositoryReading(
  db: Db,
  workstreamId: string,
  kind: RepositoryReadingKind,
  error: string | null,
  at: Date = new Date(),
): Promise<void> {
  await db.rows(
    `insert into repository_readings (workstream_id, kind, attempted_at, checked_at, error)
       select $1, $2, $3, case when $4::text is null then $3::timestamptz end, $4::text
        where exists (select 1 from workstreams where id = $1)
     on conflict (workstream_id, kind) do update set
       attempted_at = excluded.attempted_at,
       checked_at = coalesce(excluded.checked_at, repository_readings.checked_at),
       error = excluded.error`,
    [workstreamId, kind, at.toISOString(), error ? error.slice(0, 1000) : null],
  );
}

/** A stored reading as its freshness at `now`. */
export function readingFreshness(row: Row | null | undefined, now: number = Date.now()): RepositoryReadingFreshness {
  const checkedAt = toIso(row?.checked_at ?? null);
  const checked = checkedAt ? Date.parse(checkedAt) : NaN;
  return {
    checkedAt,
    attemptedAt: toIso(row?.attempted_at ?? null),
    error: typeof row?.error === "string" && row.error ? row.error : null,
    stale: !Number.isFinite(checked) || now - checked > REPOSITORY_STALE_AFTER_MS,
  };
}

/** Each workstream's recorded readings, by workstream id. A workstream never read has no entry. */
export async function repositoryFreshness(
  db: Db,
  workstreamIds: string[],
  now: number = Date.now(),
): Promise<Map<string, RepositoryFreshness>> {
  const result = new Map<string, RepositoryFreshness>();
  if (workstreamIds.length === 0) return result;
  const rows = await db.rows<Row>(
    `select workstream_id, kind, attempted_at, checked_at, error from repository_readings where workstream_id = any($1::text[])`,
    [workstreamIds],
  );
  for (const row of rows) {
    const id = String(row.workstream_id);
    const entry = result.get(id) ?? {};
    entry[row.kind as RepositoryReadingKind] = readingFreshness(row, now);
    result.set(id, entry);
  }
  return result;
}

/**
 * A project's repository freshness in one line for the PM: the oldest
 * confirmation among the readings it relies on, and which ones are stale or
 * failing. `tracked` is the workstreams whose forge state is polled.
 */
export function freshnessSummary(
  tracked: Row[],
  trackers: { provider: string; name: string; lastSyncedAt: string | null }[],
): Row {
  let oldest: string | null = null;
  const stale: Row[] = [];
  for (const workstream of tracked) {
    const freshness: RepositoryFreshness = workstream.repository?.freshness ?? {};
    for (const kind of Object.keys(freshness) as RepositoryReadingKind[]) {
      const reading = freshness[kind]!;
      if (reading.checkedAt && (!oldest || reading.checkedAt < oldest)) oldest = reading.checkedAt;
      if (reading.stale || reading.error) {
        stale.push({ workstreamId: workstream.id, kind, checkedAt: reading.checkedAt, error: reading.error });
      }
    }
  }
  return {
    oldestCheckedAt: oldest,
    staleAfterSeconds: REPOSITORY_STALE_AFTER_MS / 1000,
    stale,
    trackers,
  };
}

/** Workstream states whose forge state is no longer polled: settled history. */
const SETTLED_WORKSTREAM_STATUSES = new Set(["done", "cancelled"]);

/**
 * The project's repository freshness for the PM context: each open
 * workstream's readings summarised, and when each tracker connection last
 * synced (tickets reach Autopilot through those).
 */
export async function projectRepositorySync(
  db: Db,
  projectId: string,
  workstreams: Row[],
): Promise<Row> {
  const trackers = await db.rows<Row>(
    `select provider, name, last_synced_at from project_integrations
      where project_id = $1 and enabled = true and provider not in ('jev','config')
      order by created_at asc`,
    [projectId],
  );
  return freshnessSummary(
    workstreams.filter((workstream) => !SETTLED_WORKSTREAM_STATUSES.has(String(workstream.status))),
    trackers.map((row) => ({ provider: String(row.provider), name: String(row.name ?? ""), lastSyncedAt: toIso(row.last_synced_at) })),
  );
}
