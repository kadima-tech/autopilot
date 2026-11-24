import { parseEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import type { EventStore } from "./store";

type Row = Record<string, any>;

const LOST_REPORT = "The run ended while the control plane restarted, so the computer's final report was not received.";

/**
 * Give every run that ended the timeline event that says so. Two cases lack
 * it after a restart: a steer or Stop (`run.stop.requested`) whose worker
 * completion never arrived, and a completion whose report arrived
 * (`finished_at` is set) but whose ending event waited on the screenshot step.
 * Runs before the boot rebuild, which then projects what this appended.
 */
export async function reconcileEndedRuns(db: Db, store: EventStore): Promise<number> {
  const runs = await db.rows<Row>(
    `select r.id, r.workstream_id, r.status, r.error, r.summary
       from runs r
      where (r.status in ('completed', 'failed', 'cancelled')
             or (r.status in ('leased', 'running') and r.finished_at is not null))
        and exists (select 1 from events e where e.run_id = r.id and e.type in ('run.queued', 'run.leased', 'run.started'))
        and not exists (select 1 from events e where e.run_id = r.id and e.type in ('run.completed', 'run.failed', 'run.cancelled'))`,
  );
  for (const run of runs) {
    const runId = String(run.id);
    const reported = run.status === "leased" || run.status === "running";
    const ended = reported ? (run.error ? "failed" : "completed") : run.status;
    const event =
      ended === "completed"
        ? parseEvent({ type: "run.completed", payload: { runId, summary: String(run.summary ?? "") } })
        : ended === "failed"
          ? parseEvent({ type: "run.failed", payload: { runId, error: String(run.error ?? LOST_REPORT) } })
          : parseEvent({ type: "run.cancelled", payload: { runId, reason: run.error ? String(run.error) : LOST_REPORT } });
    await store.appendRaw(String(run.workstream_id), [event], "system");
  }
  return runs.length;
}
