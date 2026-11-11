import { z } from "zod";

/**
 * A breakout is a focused second conversation inside one project.
 *
 * It is deliberately not a second project, board or note store. It reuses the
 * planning conversation, event, turn and action tables; these fields only add
 * the link back to the PM thread, the problem it was opened for, and the one
 * outcome that was returned.
 */
export const BreakoutStatusSchema = z.enum(["open", "returned"]);
export type BreakoutStatus = z.infer<typeof BreakoutStatusSchema>;

export const BREAKOUT_STATUS_LABELS: Record<BreakoutStatus, string> = {
  open: "Open",
  returned: "Returned to PM",
};

/** Enough to render a link from the PM thread and the project list. */
export interface BreakoutSummary {
  id: string;
  projectId: string;
  parentConversationId: string;
  parentTitle: string | null;
  title: string;
  problem: string;
  status: BreakoutStatus;
  createdAt: string;
  updatedAt: string;
  returnedAt: string | null;
}

export interface BreakoutParent {
  id: string;
  title: string;
}

/** The breakout surface itself: the problem, where it came from, and its outcome. */
export interface BreakoutView {
  title: string;
  problem: string;
  status: BreakoutStatus;
  parent: BreakoutParent;
  summary: string;
  returnedAt: string | null;
}

/**
 * A note the breakout filed. It stays a normal project note, so the PM, Notes
 * tab and future refinement all see the same record.
 */
export interface BreakoutNote {
  id: string;
  title: string;
  excerpt: string;
  status: string;
}

/** Bounds shared by the API and the return dialog. */
export const BREAKOUT_TITLE_MAX = 160;
export const BREAKOUT_PROBLEM_MAX = 8000;
export const BREAKOUT_SUMMARY_MAX = 20000;
