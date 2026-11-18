import { PlanningSettingsSchema } from "@autopilot/contracts";
import type { Db } from "../db";
import { detectUsageLimit, MAX_AUTO_CONTINUES, planPause } from "./usage-limit";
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

const clock = (at: Date) => at.toISOString().replace("T", " ").replace(/:\d{2}\.\d{3}Z$/, " UTC");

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
 * kept). The continued run reuses the same adapter and account, so billing is
 * resolved exactly as for the first run: a pause never moves a subscription
 * run onto API credits.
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

  const plan = planPause(hit, accounts.flatMap((instance) => instance.usage.windows), now);
  const continues = Number(run.continues ?? 0);
  const enabled = workstream?.project_id ? await autoContinueEnabled(db, String(workstream.project_id)) : true;
  // A run billed to credits is not waiting on a subscription window: a person decides what to spend.
  const credits = run.billing_mode === "credits";
  const capped = continues >= MAX_AUTO_CONTINUES;
  const automatic = enabled && !credits && !capped;

  const when = plan.resetAt ? `resets ${clock(plan.resetAt)}` : "its reset time is not known";
  const next = automatic
    ? `Continues automatically at ${clock(plan.resumeAt)} (continue ${continues + 1} of ${MAX_AUTO_CONTINUES}).`
    : capped
      ? `It was already continued ${MAX_AUTO_CONTINUES} times, so it waits for you to resume it.`
      : credits
        ? "This run is billed to API credits, so it waits for you to resume it."
        : "Automatic continue is off for this project, so it waits for you to resume it.";
  return {
    pausedUntil: automatic ? plan.resumeAt : null,
    payload: {
      reason: `Paused on the ${plan.limit} (${when}). ${next}`,
      limit: plan.limit,
      resetsAt: plan.resetAt?.toISOString() ?? null,
      resumeAt: automatic ? plan.resumeAt.toISOString() : null,
      autoContinue: automatic,
      continues,
      maxContinues: MAX_AUTO_CONTINUES,
    },
  };
}
