import {
  changeRequestReadiness,
  type ChangeRequestReadiness,
  type CiObservation,
  pushRefusalFix,
  type PushRefusalKind,
  type WorkstreamPresentation,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { unpushedWorkOf } from "./forge-workspace";
import { loadWorkstreamView } from "./views";

type Row = Record<string, any>;

const MAX_ERROR = 600;

/**
 * A workstream's state as the platform recorded it, built from its
 * projection (the workstream view and its projected columns). It is what a
 * run is briefed with and what `autopilot status` returns, so an agent reads
 * the same state the header and the sidebar show.
 */
export interface WorkstreamStateBrief {
  workstreamId: string;
  title: string;
  branch: string;
  baseBranch: string;
  status: string;
  /** The last event folded into this state. */
  version: number;
  presentation: WorkstreamPresentation;
  /** The newest commit known to be on the forge. */
  headSha: string | null;
  /** Commits only one computer holds, and why the forge refused them when it did. */
  unpushed: { computer: string; sha: string; refused: PushRefusalKind | null; fix: string | null } | null;
  changeRequest: { url: string; number: number; state: string; readiness: ChangeRequestReadiness } | null;
  ci: CiObservation | null;
  /** How the run before this one ended; null on a first run. */
  previousRun: { id: string; status: "completed" | "failed" | "cancelled"; error: string | null } | null;
  attentions: Array<{ kind: string; severity: string; title: string }>;
}

/** The workstream's state, or null for an unknown workstream. `runId` is the run asking, left out of `previousRun`. */
export async function loadWorkstreamState(db: Db, workstreamId: string, runId?: string | null): Promise<WorkstreamStateBrief | null> {
  const view = await loadWorkstreamView(db, workstreamId);
  if (!view) return null;
  const row = await db.one<Row>(
    `select w.head_sha, w.unpushed_runtime_id, w.unpushed_sha, w.unpushed_refused, r.name as unpushed_runtime_name
       from workstreams w left join runtimes r on r.id = w.unpushed_runtime_id
      where w.id = $1`,
    [workstreamId],
  );
  const previous = await db.one<Row>(
    `select id, status, error from runs
      where workstream_id = $1 and id is distinct from $2 and status in ('completed', 'failed', 'cancelled')
      order by created_at desc limit 1`,
    [workstreamId, runId ?? null],
  );
  const held = row ? unpushedWorkOf(row) : null;
  const change = view.changeRequest ?? null;
  return {
    workstreamId: view.id,
    title: view.title,
    branch: view.branch,
    baseBranch: view.baseBranch,
    status: view.status,
    version: view.version,
    presentation: view.presentation,
    headSha: row?.head_sha ? String(row.head_sha) : null,
    unpushed: held
      ? {
          computer: String(row?.unpushed_runtime_name ?? held.runtimeId),
          sha: held.sha,
          refused: held.refused,
          fix: held.refused ? pushRefusalFix(held.refused) : null,
        }
      : null,
    changeRequest: change
      ? { url: change.url, number: change.number, state: change.state, readiness: changeRequestReadiness(change) }
      : view.prUrl
        ? { url: view.prUrl, number: view.prNumber ?? 0, state: "open", readiness: "unknown" }
        : null,
    ci: view.ci ?? null,
    previousRun: previous
      ? { id: String(previous.id), status: previous.status, error: previous.error ? String(previous.error).slice(0, MAX_ERROR) : null }
      : null,
    attentions: view.attentions.map((item) => ({ kind: item.kind, severity: item.severity, title: item.title })),
  };
}

function ciLine(ci: CiObservation | null): string {
  if (!ci) return "CI: not read yet.";
  if (ci.state !== "ok") return `CI: could not be read (${ci.state}).`;
  if (!ci.status) return "CI: nothing has run on this branch yet.";
  return `CI: ${ci.status}${ci.conclusion ? ` (${ci.conclusion})` : ""}.`;
}

/** The state as lines a person or an agent reads. */
export function workstreamStateLines(state: WorkstreamStateBrief): string[] {
  const lines: string[] = [];
  const previous = state.previousRun;
  if (previous) {
    lines.push(
      previous.status === "failed"
        ? `The previous run failed: ${previous.error ?? "no reason was recorded"}`
        : previous.status === "cancelled"
          ? "The previous run was stopped before it finished."
          : "The previous run completed.",
    );
  }
  lines.push(`State: ${state.presentation.label}.`);
  if (state.unpushed) {
    lines.push(`Commits (${state.unpushed.sha.slice(0, 7)}) exist only on ${state.unpushed.computer}; the forge does not have them.`);
    if (state.unpushed.fix) lines.push(`The forge refused them, and will again until this is fixed: ${state.unpushed.fix}`);
  } else if (state.headSha) {
    lines.push(`The forge has the branch ${state.branch} at ${state.headSha.slice(0, 7)}.`);
  }
  const change = state.changeRequest;
  lines.push(
    change ? `Pull request: ${change.url} (${change.readiness === "unknown" ? change.state : change.readiness}).` : "No pull request is open yet.",
  );
  if (change || state.ci) lines.push(ciLine(state.ci));
  for (const item of state.attentions) lines.push(`Waiting on the user: ${item.title}`);
  return lines;
}

const STATUS_TOOL_LINE =
  "Check before you claim: run `autopilot status` to read this state again at any point (pushed commits, pull request, CI, what waits on the user).";

/**
 * The brief a run of a workstream starts with. A resumed harness session
 * stops before the platform pushes and opens the pull request, so the agent
 * would otherwise assume both happened. A first run has no state to report.
 */
export function workstreamBrief(state: WorkstreamStateBrief, options: { statusTool: boolean }): string {
  if (!state.previousRun) return options.statusTool ? `\n\n${STATUS_TOOL_LINE}` : "";
  return [
    "",
    "",
    "## Where this work stands (recorded by the platform)",
    ...workstreamStateLines(state).map((line) => `- ${line}`),
    "Describe the state as this says it is: do not report work as pushed or a pull request as open unless it says so.",
    ...(options.statusTool ? [STATUS_TOOL_LINE] : []),
  ].join("\n");
}

/** The kickoff brief for `runId` of a workstream. */
export async function runKickoffBrief(db: Db, workstreamId: string, runId: string, options: { statusTool: boolean }): Promise<string> {
  const state = await loadWorkstreamState(db, workstreamId, runId);
  return state ? workstreamBrief(state, options) : "";
}
