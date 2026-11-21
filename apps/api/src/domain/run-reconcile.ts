import { parseEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import type { EventStore } from "./store";

type Row = Record<string, any>;

const LOST_REPORT = "The run ended while the control plane restarted, so the computer's final report was not received.";

/**
 * Give every run the table records as ended the timeline event that says so.
 * A steering interrupt marks its run cancelled and leaves the event to the
 * worker's completion; a restart before that completion arrives would leave
 * the projection counting the run as running forever. Runs before the boot
 * rebuild, which then projects what this appended.
 */
export async function reconcileEndedRuns(db: Db, store: EventStore): Promise<number> {
  const runs = await db.rows<Row>(
    `select r.id, r.workstream_id, r.status, r.error, r.summary
       from runs r
      where r.status in ('completed', 'failed', 'cancelled')
        and exists (select 1 from events e where e.run_id = r.id and e.type in ('run.queued', 'run.leased', 'run.started'))
        and not exists (select 1 from events e where e.run_id = r.id and e.type in ('run.completed', 'run.failed', 'run.cancelled'))`,
  );
  for (const run of runs) {
    const runId = String(run.id);
    const event =
      run.status === "completed"
        ? parseEvent({ type: "run.completed", payload: { runId, summary: String(run.summary ?? "") } })
        : run.status === "failed"
          ? parseEvent({ type: "run.failed", payload: { runId, error: String(run.error ?? LOST_REPORT) } })
          : parseEvent({ type: "run.cancelled", payload: { runId, reason: run.error ? String(run.error) : LOST_REPORT } });
    await store.appendRaw(String(run.workstream_id), [event], "system");
  }
  return runs.length;
}
