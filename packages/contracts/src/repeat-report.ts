import { z } from "zod";

/**
 * This module is imported as `@autopilot/contracts/repeat-report`, not through
 * the package index, like `discovery`: the types reach clients through
 * `ProjectTaskCard`, and the agent writes the note through `autopilot
 * investigate note`.
 *
 * A repeat report (§3.6 of agents-investigate-what-the-user-sees.md): a
 * report of a symptom an earlier ticket already claimed to fix. Its first run
 * is an investigation, not a fix: the agent looks where the failure happens
 * with `autopilot investigate` and writes on the ticket why the earlier fixes
 * did not hold. The engineering run starts after that, with the note in its
 * brief.
 */

/** The heading a bug report puts above the earlier reports of its symptom (`apps/server/src/plugins/github/bug_report.rs`). */
export const BUG_REPORT_EARLIER_HEADING = "### Earlier attempts";
/** The prefix of a bug report's symptom key (`sym_` and 12 hex digits). */
export const BUG_REPORT_SYMPTOM_PREFIX = "sym_";
const SYMPTOM_PATTERN = new RegExp(`\\b${BUG_REPORT_SYMPTOM_PREFIX}[0-9a-f]{12}\\b`);

/** What makes a ticket a repeat report, read from its text. */
export interface RepeatReport {
  /** The earlier reports the ticket names, by issue number, in order. */
  earlierIssues: number[];
  /** The symptom key of the failing call it reports, when it has one. */
  symptom: string | null;
}

/**
 * The earlier attempts and symptom a ticket's text carries. A bug report
 * filed from the app lists the earlier reports of its symptom under
 * {@link BUG_REPORT_EARLIER_HEADING}, one top-level bullet each (`- [#573](…)`);
 * the pull requests below each are nested and not counted. Returns null when
 * the text names neither.
 */
export function repeatReportOf(text: string | null | undefined): RepeatReport | null {
  const body = String(text ?? "");
  const symptom = SYMPTOM_PATTERN.exec(body)?.[0] ?? null;
  const earlierIssues: number[] = [];
  const start = body.indexOf(BUG_REPORT_EARLIER_HEADING);
  if (start >= 0) {
    const rest = body.slice(start + BUG_REPORT_EARLIER_HEADING.length);
    const end = rest.search(/\n#{1,3} /);
    const section = end >= 0 ? rest.slice(0, end) : rest;
    for (const match of section.matchAll(/^- \[?#(\d+)\b/gm)) {
      const number = Number(match[1]);
      if (number > 0 && !earlierIssues.includes(number)) earlierIssues.push(number);
    }
  }
  return earlierIssues.length || symptom ? { earlierIssues, symptom } : null;
}

export const INVESTIGATION_STATUSES = ["investigating", "recorded", "blocked"] as const;
export type InvestigationStatus = (typeof INVESTIGATION_STATUSES)[number];

/** The words the ticket, the board and the conversation share for a state. */
export const INVESTIGATION_STATE_LABELS: Record<InvestigationStatus, string> = {
  investigating: "Investigating · Why the earlier fixes didn't hold",
  recorded: "Investigated · Earlier fixes explained",
  blocked: "Needs you · Missing access to investigate",
};

export const INVESTIGATION_TEXT_MAX = 8000;
export const INVESTIGATION_ITEM_MAX = 1000;
export const INVESTIGATION_LIST_MAX = 20;

/** The investigation on a repeat report's ticket, as the board and the ticket page read it. */
export interface ProjectTaskInvestigation {
  status: InvestigationStatus;
  /** The earlier attempts it answers for, as the ticket names them ("#573"; a done ticket's title). */
  earlier: string[];
  /** Why the earlier fixes didn't hold. Empty until recorded. */
  whyEarlierFixesDidNotHold: string;
  /** What `autopilot investigate` showed: the reads, commands and output that support it. */
  evidence: string[];
  /** The access that is missing, when blocked. */
  missingAccess: string | null;
  /** The investigation run's workstream. */
  workstreamId: string | null;
  updatedAt: string;
  /** The state in words: one wording for the board, the ticket and the conversation. */
  label: string;
  /** True while nothing may be implemented: the investigation has not been written yet, or waits on the user. */
  open: boolean;
}

const item = z.string().trim().min(1).max(INVESTIGATION_ITEM_MAX);

/** What the investigation run records with `autopilot investigate note`. */
export const InvestigationNoteSchema = z.object({
  why: z.string().trim().max(INVESTIGATION_TEXT_MAX).default(""),
  evidence: z.array(item).max(INVESTIGATION_LIST_MAX).default([]),
  missingAccess: z.string().trim().max(INVESTIGATION_ITEM_MAX).optional(),
});
export type InvestigationNoteInput = z.infer<typeof InvestigationNoteSchema>;

/** Whether an investigation keeps a ticket from being implemented. */
export function investigationIsOpen(investigation: Pick<ProjectTaskInvestigation, "status"> | null | undefined): boolean {
  return investigation != null && investigation.status !== "recorded";
}

/**
 * The conversation's and the ticket's account of an investigation. One text,
 * so the run conversation, the ticket and the next run's brief say the same.
 */
export function investigationMessage(investigation: ProjectTaskInvestigation): string {
  const lines: string[] = [`Investigation · ${INVESTIGATION_STATE_LABELS[investigation.status]}`];
  if (investigation.earlier.length) lines.push(`Earlier attempts: ${investigation.earlier.join(", ")}`);
  if (investigation.whyEarlierFixesDidNotHold) lines.push(`Why the earlier fixes didn't hold: ${investigation.whyEarlierFixesDidNotHold}`);
  if (investigation.evidence.length) lines.push(`Evidence: ${investigation.evidence.join("; ")}`);
  if (investigation.status === "blocked") {
    lines.push(`Missing access: ${investigation.missingAccess ?? "not named"}`);
    lines.push("Nothing is implemented until the investigation can look where the failure happens.");
  }
  return lines.join("\n");
}
