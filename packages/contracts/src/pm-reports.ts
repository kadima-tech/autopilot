import { z } from "zod";
import { ImageOutput } from "./attachments";
import { VisualEvidence } from "./visual-evidence";

/*
 * What the project manager tells the user about work it does not run itself.
 *
 * A worker event (completion, failure, stall, approval request) becomes at
 * most one report in the project's PM conversation. The mapping, the wording
 * and the escalation boundary live here so the API, the PM transcript and the
 * native client agree on what a report says and who has to act.
 */

export const PmReportKind = z.enum(["completed", "failed", "blocked", "needs_decision"]);
export type PmReportKind = z.infer<typeof PmReportKind>;

export const PmReportDisposition = z.enum(["informational", "decision_required"]);
export type PmReportDisposition = z.infer<typeof PmReportDisposition>;

export const PmOperation = z.enum([
  "report",
  "file_note",
  "update_plan",
  "propose_follow_up",
  "review_change",
  "merge",
  "deploy",
  "approve_request",
  "approve_design",
  "retry_run",
  "start_work",
  "publish_change",
  "change_project_state",
]);
export type PmOperation = z.infer<typeof PmOperation>;

export const PM_OPERATION_LABELS: Record<PmOperation, string> = {
  report: "Keep this thread up to date",
  file_note: "File the outcome as a follow-up note",
  update_plan: "Update the project plan",
  propose_follow_up: "Propose a follow-up ticket for approval",
  review_change: "Review the change",
  merge: "Merge the change",
  deploy: "Deploy",
  approve_request: "Approve or deny the request",
  approve_design: "Approve the design",
  retry_run: "Retry the run",
  start_work: "Start new work",
  publish_change: "Open the review request",
  change_project_state: "Change the project's state",
};

export const PmReportStep = z.object({ operation: PmOperation, label: z.string() });
export type PmReportStep = z.infer<typeof PmReportStep>;

export const PmReportSchema = z.object({
  dedupeKey: z.string().min(1),
  kind: PmReportKind,
  disposition: PmReportDisposition,
  /** A short report for work with nothing to review. */
  terse: z.boolean().default(false),
  title: z.string(),
  happened: z.string(),
  means: z.string(),
  /** What the user must do; null for an informational report. */
  userAction: z.string().nullable().default(null),
  pmHandles: z.array(PmReportStep).default([]),
  escalated: z.array(PmReportStep).default([]),
  workstreamId: z.string(),
  workstreamTitle: z.string(),
  projectTaskId: z.string().nullable().default(null),
  runId: z.string().nullable().default(null),
  /** The workstream attention item that notifies about the same event. */
  attentionKey: z.string().nullable().default(null),
  sourceSeq: z.number(),
  occurredAt: z.string(),
  /** The screenshots a completed run attached, so the report shows the result without opening the branch. */
  images: z.array(ImageOutput).default([]),
  /** Whether a completed run's change was visual and whether evidence came with it. */
  visualEvidence: VisualEvidence.nullable().default(null),
  /** The whole report as plain text, for the PM transcript and plain clients. */
  text: z.string(),
});
export type PmReport = z.infer<typeof PmReportSchema>;

export interface PmReportSource {
  seq: number;
  type: string;
  payload: Record<string, unknown>;
  createdAt: string;
}

export interface PmReportSubject {
  workstreamId: string;
  workstreamTitle: string;
  projectTaskId?: string | null;
  /** Files the run changed, when the event itself carries no diffstat. */
  changedFiles?: number;
}
