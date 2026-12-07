import type { LeaseGitMirror } from "@autopilot/contracts";
import type { Db } from "../db";

/** A write from a lease that no longer holds its turn: wrong lease, epoch or runtime, or expired. */
export class StaleLeaseError extends Error {}

/**
 * The workstream lease table. A run's lease is its `leases` row: both
 * processes read, renew, end and expire it with single statements, so the row
 * lock decides every race (a completion against an expiry, a late write
 * against a re-grant) and no process keeps a copy. The Rust server's half is
 * `apps/server/src/domain/lease_fence.rs`; see "The worker hub" in `docs/server.md`.
 */
export const LEASE_TTL = "60 seconds";

export interface Lease {
  leaseId: string;
  runId: string;
  runtimeId: string;
  workstreamId: string;
  epoch: number;
  /** Set for a `git` transport lease on a mirror workstream: what its token may read and write. */
  git?: LeaseGitMirror;
  /** The worker process that holds it; a restarted process must not adopt it. */
  incarnation?: string;
}

type Row = Record<string, any>;

function leaseGit(value: unknown): LeaseGitMirror | undefined {
  try {
    const parsed = typeof value === "string" ? JSON.parse(value) : value;
    return parsed && typeof parsed === "object" ? (parsed as LeaseGitMirror) : undefined;
  } catch {
    return undefined;
  }
}

const RETURNING = `l.id as lease_id, l.run_id, l.runtime_id, l.epoch, l.git as lease_git, l.runtime_incarnation as lease_incarnation,
  (select workstream_id from runs where id = l.run_id) as workstream_id`;

function toLease(row: Row): Lease {
  const git = row.lease_git ? leaseGit(row.lease_git) : undefined;
  return {
    leaseId: String(row.lease_id),
    runId: String(row.run_id),
    runtimeId: String(row.runtime_id),
    workstreamId: String(row.workstream_id),
    epoch: Number(row.epoch),
    ...(git ? { git } : {}),
    ...(row.lease_incarnation ? { incarnation: String(row.lease_incarnation) } : {}),
  };
}

/**
 * The fence: the write must come from the runtime, lease and epoch of an
 * active, unexpired lease. A match renews it, since any traffic proves the run
 * alive; `end` also completes it, so the git token stops working before the
 * pushed ref is read. Anything else writes nothing.
 */
export async function fenceLease(
  db: Db,
  runtimeId: string,
  fence: { runId: string; leaseId: string; epoch: number },
  end = false,
): Promise<Lease> {
  const row = await db.one<Row>(
    `update leases l set expires_at = now() + interval '${LEASE_TTL}'${end ? ", status = 'completed'" : ""}
      where l.id = $1 and l.run_id = $2 and l.epoch = $3 and l.runtime_id = $4 and l.status = 'active' and l.expires_at > now()
      returning ${RETURNING}`,
    [fence.leaseId, fence.runId, fence.epoch, runtimeId],
  );
  if (!row) throw new StaleLeaseError(`stale lease epoch for run ${fence.runId}`);
  return toLease(row);
}

/** Renew a lease that is still active. */
export async function renewLease(db: Db, leaseId: string): Promise<void> {
  await db.rows(`update leases set expires_at = now() + interval '${LEASE_TTL}' where id = $1 and status = 'active'`, [leaseId]);
}

/** The runtime holding a run's active lease. */
export async function leaseHolder(db: Db, runId: string): Promise<string | null> {
  const row = await db.one<Row>(
    `select runtime_id from leases where run_id = $1 and status = 'active' order by created_at desc limit 1`,
    [runId],
  );
  return row ? String(row.runtime_id) : null;
}

/** How many active leases one runtime (or every runtime) holds. */
export async function activeLeaseCount(db: Db, runtimeId?: string): Promise<number> {
  const row = await db.one<Row>(
    `select count(*)::int as n from leases where status = 'active' and ($1::text is null or runtime_id = $1)`,
    [runtimeId ?? null],
  );
  return Number(row?.n ?? 0);
}

/** The active lease a git endpoint token was minted for, and whether it is unexpired. */
export async function leaseForGitToken(db: Db, token: string): Promise<{ lease: Lease; live: boolean } | null> {
  if (!token) return null;
  const row = await db.one<Row>(
    `select ${RETURNING}, l.expires_at > now() as live from leases l
      where l.status = 'active' and l.git->>'token' = $1 order by l.created_at desc limit 1`,
    [token],
  );
  return row ? { lease: toLease(row), live: row.live === true } : null;
}

/** End every lease whose time ran out, and return them. */
export async function expireLapsedLeases(db: Db): Promise<Lease[]> {
  const rows = await db.rows<Row>(
    `update leases l set status = 'expired' where l.status = 'active' and l.expires_at <= now() returning ${RETURNING}`,
  );
  return rows.map(toLease);
}

/** Let one run's lease lapse now (tests). */
export async function lapseLease(db: Db, runId: string): Promise<void> {
  await db.rows(`update leases set expires_at = now() - interval '1 millisecond' where run_id = $1 and status = 'active'`, [runId]);
}
