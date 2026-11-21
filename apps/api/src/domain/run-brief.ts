import type { PushRefusalKind } from "@autopilot/contracts";
import type { Db } from "../db";
import { pushRefusalFix, unpushedWorkOf } from "./forge-workspace";

type Row = Record<string, any>;

const MAX_ERROR = 600;

export interface PreviousRunState {
  status: "completed" | "failed" | "cancelled";
  error: string | null;
  prUrl: string | null;
  unpushed: { computer: string; sha: string; refused: PushRefusalKind | null } | null;
}

/**
 * How the previous run ended, as the platform recorded it. A resumed harness
 * session stops before the platform pushes and opens the pull request, so the
 * agent would otherwise assume both happened.
 */
export function runBrief(state: PreviousRunState): string {
  const ended =
    state.status === "failed"
      ? `It failed: ${(state.error ?? "no reason was recorded").slice(0, MAX_ERROR)}`
      : state.status === "cancelled"
        ? "It was stopped before it finished."
        : "It completed.";
  const lines = [ended];
  if (state.unpushed) {
    const { computer, sha, refused } = state.unpushed;
    lines.push(`Its commits (${sha.slice(0, 7)}) exist only on ${computer}; the forge does not have them.`);
    if (refused) lines.push(`The forge refused them, and will again until this is fixed: ${pushRefusalFix(refused)}`);
  }
  lines.push(state.prUrl ? `Pull request: ${state.prUrl}` : "No pull request is open yet.");
  return [
    "",
    "",
    "## How the previous run ended (recorded by the platform)",
    ...lines.map((line) => `- ${line}`),
    "Describe the state as this says it is: do not report work as pushed or a pull request as open unless it says so.",
  ].join("\n");
}

/** The brief for a run of a workstream, or "" for its first run. */
export async function previousRunBrief(db: Db, workstreamId: string, runId: string): Promise<string> {
  const previous = await db.one<Row>(
    `select status, error from runs
      where workstream_id = $1 and id <> $2 and status in ('completed', 'failed', 'cancelled')
      order by created_at desc limit 1`,
    [workstreamId, runId],
  );
  if (!previous) return "";
  const ws = await db.one<Row>(
    `select w.pr_url, w.unpushed_runtime_id, w.unpushed_sha, w.unpushed_refused, r.name as unpushed_runtime_name
       from workstreams w left join runtimes r on r.id = w.unpushed_runtime_id
      where w.id = $1`,
    [workstreamId],
  );
  const held = ws ? unpushedWorkOf(ws) : null;
  return runBrief({
    status: previous.status,
    error: previous.error ? String(previous.error) : null,
    prUrl: ws?.pr_url ? String(ws.pr_url) : null,
    unpushed: held ? { computer: String(ws?.unpushed_runtime_name ?? held.runtimeId), sha: held.sha, refused: held.refused } : null,
  });
}
