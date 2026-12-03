import type { CiObservation } from "@autopilot/contracts";
import type { Db } from "../db";
import { SUMMARY_LIMIT, type RepositoryCi } from "./repository-ci";
import { recordRepositoryReading } from "./repository-freshness";
import type { EventStore } from "./store";

type Row = Record<string, any>;

/** How often the workstreams awaiting review have their CI read. */
export const CI_WATCH_INTERVAL_MS = 60_000;

const sameReading = (a: Partial<CiObservation> | null, b: CiObservation) =>
  !!a && a.state === b.state && (a.status ?? null) === b.status && (a.conclusion ?? null) === b.conclusion;

type BranchFailedListener = (workstreamId: string) => Promise<void>;
let branchFailed: BranchFailedListener | null = null;

/**
 * Told when a workstream's branch CI is newly read as failed. The CI plugin
 * sets it; it decides whether the project's workflow does anything.
 */
export function setBranchCiFailedListener(listener: BranchFailedListener | null): void {
  branchFailed = listener;
}

/** Tell the listener a workstream's branch CI newly read as failed; the Rust server asks the plugin host for it too. */
export async function notifyBranchCiFailed(workstreamId: string): Promise<void> {
  await branchFailed?.(workstreamId).catch(() => undefined);
}

/** CI states that mean the provider did not answer, so nothing was confirmed. */
const UNANSWERED_STATES = new Set(["error", "denied", "connection_required"]);

/**
 * Records a CI reading as `ci.observed` when it differs from the last one.
 * A failed read (`error`) is not recorded: a hiccup must not wipe the last
 * known CI from the header and the sidebar. Every reading, failed or not, is
 * recorded as an attempt (`repository_readings`), so how fresh the stored CI
 * is stays visible even while it does not change. A reading that newly went
 * red is passed to the branch-failure listener.
 */
export function ciObserver(db: Db, events: EventStore) {
  return async (workstreamId: string, reading: CiObservation, message?: string | null): Promise<void> => {
    const unanswered = UNANSWERED_STATES.has(reading.state);
    await recordRepositoryReading(db, workstreamId, "ci", unanswered ? (message || `CI could not be read (${reading.state})`) : null);
    if (reading.state === "error") return;
    const row = await db.one<Row>(`select ci_status from workstreams where id = $1`, [workstreamId]);
    const before = typeof row?.ci_status === "string" ? JSON.parse(row.ci_status) : (row?.ci_status ?? null);
    if (sameReading(before, reading)) return;
    await events.append(workstreamId, [{ type: "ci.observed", payload: { ...reading } }], "system");
    if (reading.state === "ok" && reading.status === "failed") await notifyBranchCiFailed(workstreamId);
  };
}

/**
 * Reads the CI of every open workstream with a branch once a minute, so its
 * presentation and the PM follow CI without a client asking. A workstream
 * still being worked on is included: a push made while it runs (by the
 * worker or by hand) has CI the PM should see as soon as it reports.
 */
export class CiWatch {
  private timer: NodeJS.Timeout | null = null;

  constructor(
    private readonly db: Db,
    private readonly ci: Pick<RepositoryCi, "summaries">,
    private readonly intervalMs = CI_WATCH_INTERVAL_MS,
  ) {}

  start(): void {
    if (this.timer || this.intervalMs <= 0) return;
    this.timer = setInterval(() => void this.tick().catch(() => undefined), this.intervalMs);
    this.timer.unref?.();
  }

  stop(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  async tick(): Promise<void> {
    const rows = await this.db.rows<Row>(
      `select id from workstreams
        where not archived and status not in ('done', 'cancelled', 'backlog') and coalesce(branch, '') <> '' and repo_id is not null
        order by updated_at desc`,
    );
    // One summary read covers at most SUMMARY_LIMIT; read the rest in further
    // batches so the oldest open workstreams are never silently left out.
    const ids = rows.map((row) => String(row.id));
    for (let start = 0; start < ids.length; start += SUMMARY_LIMIT) {
      await this.ci.summaries(ids.slice(start, start + SUMMARY_LIMIT));
    }
  }
}
