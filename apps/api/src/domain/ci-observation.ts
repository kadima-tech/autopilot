import type { CiObservation } from "@autopilot/contracts";
import type { Db } from "../db";
import type { RepositoryCi } from "./repository-ci";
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

/**
 * Records a CI reading as `ci.observed` when it differs from the last one.
 * A failed read (`error`) is not recorded: a hiccup must not wipe the last
 * known CI from the header and the sidebar. A reading that newly went red is
 * passed to the branch-failure listener.
 */
export function ciObserver(db: Db, events: EventStore) {
  return async (workstreamId: string, reading: CiObservation): Promise<void> => {
    if (reading.state === "error") return;
    const row = await db.one<Row>(`select ci_status from workstreams where id = $1`, [workstreamId]);
    const before = typeof row?.ci_status === "string" ? JSON.parse(row.ci_status) : (row?.ci_status ?? null);
    if (sameReading(before, reading)) return;
    await events.append(workstreamId, [{ type: "ci.observed", payload: { ...reading } }], "system");
    if (reading.state === "ok" && reading.status === "failed" && branchFailed) {
      await branchFailed(workstreamId).catch(() => undefined);
    }
  };
}

/**
 * Reads the CI of every workstream awaiting review once a minute, so its
 * presentation follows CI without a client asking.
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
        where not archived and status in ('ready_for_review', 'ready_to_merge') and coalesce(branch, '') <> '' and repo_id is not null
        order by updated_at desc`,
    );
    if (rows.length) await this.ci.summaries(rows.map((row) => String(row.id)));
  }
}
