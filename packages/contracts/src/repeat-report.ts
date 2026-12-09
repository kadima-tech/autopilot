import { z } from "zod";

/** What makes a ticket a repeat report, read from its text. */
export interface RepeatReport {
  /** The earlier reports the ticket names, by issue number, in order. */
  earlierIssues: number[];
  /** The symptom key of the failing call it reports, when it has one. */
  symptom: string | null;
}

export const INVESTIGATION_STATUSES = ["investigating", "recorded", "blocked"] as const;
export type InvestigationStatus = (typeof INVESTIGATION_STATUSES)[number];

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
