import {
  INVESTIGATION_STATE_LABELS,
  INVESTIGATION_STATUSES,
  InvestigationNoteSchema,
  investigationIsOpen,
  investigationMessage,
  repeatReportOf,
  type InvestigationStatus,
  type ProjectTaskInvestigation,
} from "@autopilot/contracts/repeat-report";
import type { Db } from "../db";
import { discoveryFromRow } from "./discovery";

type Row = Record<string, any>;

/**
 * A second report of the same failure starts with an investigation (§3.6 of
 * agents-investigate-what-the-user-sees.md).
 *
 * A ticket is a repeat report when its text names earlier reports of the
 * same symptom (the bug report's "Earlier attempts"), or carries the symptom
 * key of a ticket that was already done. Its first run, whoever starts it (the
 * PM, the board, an automatic start), is an investigation run: it must use
 * `autopilot investigate`, and writes on the ticket why the earlier fixes
 * didn't hold before any code is changed. When that run ends, the platform
 * closes it and starts the engineering run, whose brief carries the note.
 *
 * The record lives on the ticket (`project_tasks.investigation`), so the board,
 * the ticket page, the PM and the run read one state.
 */

/** Ticket states in which an earlier ticket claimed its fix. */
const CLAIMED_FIXED = ["in_review", "done"];
const EARLIER_MAX = 10;

function parseRecord(value: unknown): Record<string, any> | null {
  let raw = value;
  if (typeof raw === "string") {
    try {
      raw = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  return raw && typeof raw === "object" && !Array.isArray(raw) ? (raw as Record<string, any>) : null;
}

const asList = (value: unknown): string[] => (Array.isArray(value) ? value.map((entry) => String(entry)) : []);

/** The stored investigation, or null when the ticket has none. */
export function investigationFromRow(row: Row): ProjectTaskInvestigation | null {
  if (String(row.kind ?? "feature") === "design") return null;
  const raw = parseRecord(row.investigation);
  if (!raw) return null;
  const status = (INVESTIGATION_STATUSES as readonly string[]).includes(raw.status) ? (raw.status as InvestigationStatus) : null;
  if (!status) return null;
  return withLabel({
    status,
    earlier: asList(raw.earlier),
    whyEarlierFixesDidNotHold: String(raw.whyEarlierFixesDidNotHold ?? ""),
    evidence: asList(raw.evidence),
    missingAccess: raw.missingAccess ? String(raw.missingAccess) : null,
    workstreamId: raw.workstreamId ? String(raw.workstreamId) : null,
    updatedAt: String(raw.updatedAt ?? ""),
  });
}

function withLabel(stored: Omit<ProjectTaskInvestigation, "label" | "open">): ProjectTaskInvestigation {
  return { ...stored, label: INVESTIGATION_STATE_LABELS[stored.status], open: investigationIsOpen(stored) };
}

async function save(db: Db, taskId: string, investigation: ProjectTaskInvestigation): Promise<void> {
  const { label: _label, open: _open, ...stored } = investigation;
  await db.rows(`update project_tasks set investigation = $2::jsonb, updated_at = now() where id = $1`, [taskId, JSON.stringify(stored)]);
}

/**
 * The earlier attempts a ticket repeats, in words ("#573 Capture fails"), or
 * null when it is not a repeat report. A symptom key alone counts only when
 * another ticket of the project with the same key was already claimed fixed.
 */
export async function repeatReportEarlier(db: Db, task: Row): Promise<string[] | null> {
  if (String(task.kind ?? "feature") === "design") return null;
  const report = repeatReportOf(`${task.objective ?? ""}`);
  if (!report) return null;
  const projectId = String(task.project_id);
  const earlier: string[] = [];
  const named = report.earlierIssues.slice(0, EARLIER_MAX);
  if (named.length) {
    const rows = await db.rows<Row>(
      `select external_number, title from project_tasks where project_id = $1 and external_number = any($2::int[])`,
      [projectId, named],
    );
    const titles = new Map(rows.map((row) => [Number(row.external_number), String(row.title ?? "")]));
    for (const number of named) earlier.push(titles.get(number) ? `#${number} ${titles.get(number)}` : `#${number}`);
  }
  if (report.symptom) {
    const rows = await db.rows<Row>(
      `select title, external_number from project_tasks
        where project_id = $1 and id <> $2 and status = any($3::text[]) and position($4 in objective) > 0
        order by created_at asc limit ${EARLIER_MAX}`,
      [projectId, String(task.id), CLAIMED_FIXED, report.symptom],
    );
    for (const row of rows) {
      const number = row.external_number == null ? null : Number(row.external_number);
      if (number != null && named.includes(number)) continue;
      earlier.push(number != null ? `#${number} ${String(row.title ?? "")}` : String(row.title ?? ""));
    }
  }
  return earlier.length ? earlier : null;
}

export const INVESTIGATION_NOTE_COMMAND = "autopilot investigate note";

function investigationPrompt(earlier: string[]): string {
  return `\n\n## Investigation comes first

This ticket reports a failure that earlier work already claimed to fix (${earlier.join(", ")}). This run is an investigation, not a fix: do not change code and do not open a pull request. There is no discovery step in this run.

1. Look where the failure happens with \`autopilot investigate\` (see "Investigate where it happens"): find the computer and the app, request a target, read its logs and state, run read-only commands, or watch while the user reproduces it. Read what the earlier attempts' pull requests changed.
2. Write on the ticket why the earlier fixes didn't hold, with what investigate showed:

    ${INVESTIGATION_NOTE_COMMAND} --why "<why the earlier fixes didn't hold>" --evidence "<what investigate showed>" [--evidence "<more>"]

   The note is refused until this run has used \`autopilot investigate read\`, \`run\` or \`watch\`. If you cannot reach where the failure happens, record exactly what access is missing instead, then stop:

    ${INVESTIGATION_NOTE_COMMAND} --missing-access "<the access you need>"

3. Stop. The platform starts the engineering run with your note in its brief.`;
}

function investigationBrief(investigation: ProjectTaskInvestigation): string {
  return `\n\n## Why the earlier fixes didn't hold (investigation)

An investigation run looked where this failure happens before any code was changed, and wrote this on the ticket. Start from it: fix the cause it found, and show that the failure it observed no longer happens.

${investigationMessage(investigation)}`;
}

/** Discovery states that mean engineering work on the ticket is already under way. */
const ENGINEERING_UNDER_WAY = ["proceed", "risk_accepted", "split_recorded"];

/**
 * The earlier attempts a ticket's next run must investigate, or null when its
 * next run is not an investigation: not a repeat report, the note is already
 * written, or its engineering work began before this rule existed.
 */
export async function investigationDue(db: Db, task: Row): Promise<string[] | null> {
  if (String(task.kind ?? "feature") === "design") return null;
  const current = investigationFromRow(task);
  if (current?.status === "recorded") return null;
  if (!current && ENGINEERING_UNDER_WAY.includes(discoveryFromRow(task)?.status ?? "")) return null;
  const earlier = (await repeatReportEarlier(db, task)) ?? current?.earlier ?? null;
  return earlier?.length ? earlier : null;
}

/** What a start says when the ticket's first run is an investigation. */
export const INVESTIGATION_START_NOTE =
  "This ticket repeats a failure an earlier ticket claimed to fix, so its first run investigates why the earlier fixes didn't hold before any code changes.";

/**
 * What a run on this ticket is told about the investigation. Called when the
 * lease is granted, like discovery.
 *
 * - `investigate`: the run is the investigation run; it gets no discovery.
 * - `brief`: the investigation is recorded; the engineering run starts from it.
 * - `none`: the ticket is not a repeat report (or its engineering work began
 *   before this rule existed).
 */
export async function prepareInvestigationRun(
  db: Db,
  projectTaskId: string | null | undefined,
  workstreamId: string,
): Promise<{ kind: "investigate" | "brief" | "none"; prompt: string }> {
  const none = { kind: "none" as const, prompt: "" };
  if (!projectTaskId) return none;
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
  if (!task) return none;
  const current = investigationFromRow(task);
  if (current?.status === "recorded") return { kind: "brief", prompt: investigationBrief(current) };
  const earlier = await investigationDue(db, task);
  if (!earlier) return none;
  // First run, a retry, or a re-run once the missing access was supplied.
  await save(
    db,
    projectTaskId,
    withLabel({
      status: "investigating",
      earlier,
      whyEarlierFixesDidNotHold: "",
      evidence: [],
      missingAccess: null,
      workstreamId,
      updatedAt: new Date().toISOString(),
    }),
  );
  return { kind: "investigate", prompt: investigationPrompt(earlier) };
}

/** Whether this run made an investigate call that looked at the target (a read, a command or a watch). */
async function investigatedInRun(db: Db, workstreamId: string, runId: string): Promise<boolean> {
  const row = await db.one<Row>(
    `select 1 as ok from events
      where workstream_id = $1 and type = 'tool.call'
        and payload->>'name' = 'investigate' and payload->>'runId' = $2
      limit 1`,
    [workstreamId, runId],
  );
  return Boolean(row);
}

export type InvestigationNoteResult =
  | { ok: true; investigation: ProjectTaskInvestigation; message: string; next: string }
  | { ok: false; error: string };

/**
 * The investigation run's note (`autopilot investigate note`). Refused on any
 * other run, before the run has looked with `investigate`, without saying why
 * the earlier fixes didn't hold, and once recorded.
 */
export async function recordInvestigationNote(
  db: Db,
  run: { projectTaskId: string | null | undefined; workstreamId: string; runId: string },
  rawInput: unknown,
): Promise<InvestigationNoteResult> {
  const task = run.projectTaskId ? await db.one<Row>(`select * from project_tasks where id = $1`, [run.projectTaskId]) : null;
  const current = task ? investigationFromRow(task) : null;
  if (!task || !current) return { ok: false, error: "This run is not an investigation of a repeat report, so there is no note to write." };
  if (current.status !== "investigating" || current.workstreamId !== run.workstreamId) {
    return {
      ok: false,
      error: current.status === "recorded" ? "The investigation note is already on the ticket. Stop now." : "This run is not the ticket's investigation run.",
    };
  }
  const parsed = InvestigationNoteSchema.safeParse(rawInput);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    return { ok: false, error: `Invalid investigation note: ${issue?.path.join(".") || "input"} ${issue?.message ?? ""}`.trim() };
  }
  const input = parsed.data;
  const blocked = Boolean(input.missingAccess);
  if (!blocked) {
    if (!input.why) return { ok: false, error: "Say why the earlier fixes didn't hold (--why), or name the missing access (--missing-access)." };
    if (!(await investigatedInRun(db, run.workstreamId, run.runId))) {
      return {
        ok: false,
        error:
          "Investigate first: this run has not used `autopilot investigate read`, `run` or `watch`. Look where the failure happens, then write the note. If you cannot reach it, record --missing-access.",
      };
    }
  }
  const investigation = withLabel({
    ...current,
    status: blocked ? "blocked" : "recorded",
    whyEarlierFixesDidNotHold: blocked ? "" : input.why,
    evidence: blocked ? [] : input.evidence,
    missingAccess: blocked ? input.missingAccess! : null,
    updatedAt: new Date().toISOString(),
  });
  await save(db, String(task.id), investigation);
  return {
    ok: true,
    investigation,
    message: investigationMessage(investigation),
    next: blocked
      ? "Recorded. Stop now: nothing is implemented until the access is supplied and the ticket is started again."
      : "Recorded on the ticket. Stop now: the platform starts the engineering run with this note when this run ends.",
  };
}

/** Why this run may not open a pull request, or null when it may: the investigation run never does. */
export function investigationPullRequestBlock(task: Row | null | undefined, workstreamId: string): string | null {
  const investigation = task ? investigationFromRow(task) : null;
  if (!investigation || investigation.workstreamId !== workstreamId) return null;
  return "This is the ticket's investigation run: it writes why the earlier fixes didn't hold and changes no code. The engineering run opens the pull request.";
}

/**
 * Whether this workstream's investigation is recorded, so the engineering run
 * should start once its run has ended.
 */
export async function investigationHandsOff(db: Db, projectTaskId: string | null | undefined, workstreamId: string): Promise<boolean> {
  if (!projectTaskId) return false;
  const task = await db.one<Row>(`select kind, investigation from project_tasks where id = $1`, [projectTaskId]);
  const investigation = task ? investigationFromRow(task) : null;
  return investigation?.status === "recorded" && investigation.workstreamId === workstreamId;
}
