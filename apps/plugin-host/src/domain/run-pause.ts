import { PlanningSettingsSchema, type EventInput } from "@autopilot/contracts";
import type { Db } from "../db";
import { billedToApiCredits } from "./credential-broker";
import {
  detectUsageLimit,
  MAX_AUTO_CONTINUES,
  pauseHold,
  pauseReason,
  planPause,
  RESET_GRACE_MS,
  type PauseFacts,
} from "./usage-limit";
import { listHarnessViews } from "./views";

type Row = Record<string, any>;

function parseJson(value: unknown): Record<string, any> {
  if (value && typeof value === "object") return value as Record<string, any>;
  if (typeof value !== "string") return {};
  try {
    const parsed = JSON.parse(value);
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

/** Whether a project continues its usage-limit pauses by itself. On unless the project switched it off. */
export async function autoContinueEnabled(db: Db, projectId: string): Promise<boolean> {
  const project = await db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
  const planning = parseJson(parseJson(project?.configuration).planning);
  const parsed = PlanningSettingsSchema.safeParse(planning);
  return parsed.success ? parsed.data.autoContinue : true;
}

export interface RunPause {
  /** The `run.paused` event payload, less the run it is for. */
  payload: {
    reason: string;
    limit: string;
    resetsAt: string | null;
    resumeAt: string | null;
    autoContinue: boolean;
    continues: number;
    maxContinues: number;
  };
  /** When the sweep continues the run; null leaves it for a manual resume. */
  pausedUntil: Date | null;
}

/**
 * Decide whether a failed run is a usage-limit pause, and what it waits for.
 *
 * Null keeps today's behaviour: the run fails. That is the case for any other
 * failure, and for a credential the runtime refused (the reconnect state is
 * kept). A window that resets by itself is continued automatically whatever
 * the run's billing says, unless the project switched that off or the run hit
 * the continue cap; an account out of credit always waits for a person. The
 * continued run reuses the same adapter and account, so a pause never moves a
 * subscription run onto API credits.
 */
export async function decideRunPause(
  db: Db,
  run: Row,
  workstream: Row | null,
  error: string | null | undefined,
  now = new Date(),
): Promise<RunPause | null> {
  const hit = detectUsageLimit(error, now);
  if (!hit) return null;

  const profileId = run.profile_id ? String(run.profile_id) : null;
  const harness = (await listHarnessViews(db)).find((view) => view.id === run.adapter);
  const accounts = (harness?.instances ?? []).filter((instance) => (profileId ? instance.profileId === profileId : true));
  if (accounts.some((instance) => instance.credentialStatus === "unreadable")) return null;

  return pauseOutcome({
    plan: planPause(hit, accounts.flatMap((instance) => instance.usage.windows), now),
    continues: Number(run.continues ?? 0),
    autoContinue: workstream?.project_id ? await autoContinueEnabled(db, String(workstream.project_id)) : true,
    apiCredits: billedToApiCredits(run),
  });
}

export function pauseOutcome(facts: PauseFacts): RunPause {
  const { plan } = facts;
  const automatic = pauseHold(facts) === null;
  return {
    pausedUntil: automatic ? plan.resumeAt : null,
    payload: {
      reason: pauseReason(facts),
      limit: plan.limit,
      resetsAt: plan.resetAt?.toISOString() ?? null,
      resumeAt: automatic ? plan.resumeAt.toISOString() : null,
      autoContinue: automatic,
      continues: facts.continues,
      maxContinues: MAX_AUTO_CONTINUES,
    },
  };
}

// A continued run keeps the status 'paused'; its continuation is a later attempt of the same task.
const NOT_CONTINUED = `not exists (select 1 from runs n where n.task_id = r.task_id and n.attempt > r.attempt)`;

/** Why a paused run was closed when another run of its workstream took the work over. */
export const SUPERSEDED_PAUSE_REASON = "Superseded by a later run on this workstream.";

/**
 * Close the paused runs that a later run of their workstream took over, in
 * one workstream or in all of them, and return them.
 *
 * Continuing such a run would do again what the later run already picked up,
 * so it is cancelled: the caller appends `supersededPauseEvent`, which sets the
 * status, and a run that already has one is not returned again.
 */
export async function supersedePauses(db: Db, workstreamId: string | null = null): Promise<Array<{ runId: string; workstreamId: string }>> {
  const closed = await db.rows<Row>(
    `update runs r set paused_until = null
      where r.status = 'paused' and ($1::text is null or r.workstream_id = $1)
        and ${NOT_CONTINUED}
        and exists (select 1 from runs n where n.workstream_id = r.workstream_id and n.created_at > r.created_at)
        and not exists (select 1 from events e where e.run_id = r.id and e.type = 'run.cancelled')
      returning r.id, r.workstream_id`,
    [workstreamId],
  );
  return closed.map((run) => ({ runId: String(run.id), workstreamId: String(run.workstream_id) }));
}

export const supersededPauseEvent = (runId: string): EventInput => ({
  type: "run.cancelled",
  payload: { runId, reason: SUPERSEDED_PAUSE_REASON },
});

/** Whether a run is a pause that `supersedePauses` closed. */
export async function pauseWasSuperseded(db: Db, runId: string): Promise<boolean> {
  const closed = await db.one<Row>(
    `select 1 as found from events where run_id = $1 and type = 'run.cancelled' and payload->>'reason' = $2 limit 1`,
    [runId, SUPERSEDED_PAUSE_REASON],
  );
  return Boolean(closed);
}

// Pauses recorded before a window counted as evidence end with this sentence and were never scheduled.
const UNSCHEDULED_WINDOW_HOLD = "This run is billed to API credits, so it waits for you to resume it.";

/**
 * Schedule paused runs that wait for a manual resume although their limit is
 * a window with a known reset, and return the corrected pause of each.
 *
 * Only a pause whose recorded reason is the credits sentence above, with a
 * reset time, in a project that continues automatically, and that nobody has
 * resumed yet. Anything else stays as it is for a manual resume.
 */
export async function rescheduleWindowPauses(db: Db): Promise<Array<{ runId: string; workstreamId: string; pause: RunPause }>> {
  const waiting = await db.rows<Row>(
    `select r.id, r.workstream_id, r.continues, w.project_id,
            (select e.payload from events e where e.run_id = r.id and e.type = 'run.paused' order by e.seq desc limit 1) as pause
       from runs r join workstreams w on w.id = r.workstream_id
      where r.status = 'paused' and r.paused_until is null
        and ${NOT_CONTINUED}`,
  );
  const rescheduled = [];
  for (const run of waiting) {
    const recorded = parseJson(run.pause);
    const resetAt = Date.parse(String(recorded.resetsAt ?? ""));
    if (!String(recorded.reason ?? "").endsWith(UNSCHEDULED_WINDOW_HOLD) || !Number.isFinite(resetAt)) continue;
    const pause = pauseOutcome({
      plan: {
        limit: String(recorded.limit || "usage limit"),
        exhaustion: "window",
        resetAt: new Date(resetAt),
        resumeAt: new Date(resetAt + RESET_GRACE_MS),
      },
      continues: Number(run.continues ?? 0),
      autoContinue: await autoContinueEnabled(db, String(run.project_id)),
      apiCredits: false,
    });
    if (!pause.pausedUntil) continue;
    const claimed = await db.one<Row>(
      `update runs set paused_until = $2 where id = $1 and status = 'paused' and paused_until is null returning id`,
      [run.id, pause.pausedUntil.toISOString()],
    );
    if (claimed) rescheduled.push({ runId: String(run.id), workstreamId: String(run.workstream_id), pause });
  }
  return rescheduled;
}
