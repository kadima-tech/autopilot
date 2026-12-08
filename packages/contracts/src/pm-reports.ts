import { z } from "zod";
import { ImageOutput, parseImageOutputs } from "./attachments";
import { VisualEvidence, parseVisualEvidence } from "./visual-evidence";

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

/**
 * The PM escalation boundary: the only operations the PM may carry out on its
 * own. Everything else is escalated to the user, never done silently.
 */
export const PM_HANDLED_OPERATIONS: ReadonlySet<PmOperation> = new Set<PmOperation>([
  "report",
  "file_note",
  "update_plan",
  "propose_follow_up",
]);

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

/** The boundary and the report contract, as the PM prompt states them. */
export const PM_REPORT_RULES = `Status reports: the platform posts a pm.report into this thread when a worker completes, fails, is blocked or needs a decision. Each report says what happened, what it means and whether the user must act. Do not repeat a report that is already in the conversation; refer to it. A report is about one workstream; when its ticket was continued in another workstream (on another harness or model), report on the ticket's chain (tasks[].history and its outcome), not that workstream's run alone. Escalation boundary: on your own you may only ${[...PM_HANDLED_OPERATIONS].map((operation) => PM_OPERATION_LABELS[operation].toLowerCase()).join("; ")}. Everything else (merging, deploying, approving designs or requests, retrying runs, starting work, changing project state) is escalated to the user: name it as their action and wait, never do it silently or claim it happened. Action proposals keep following the project's autonomy setting; a report never starts, retries, approves or merges anything.`;

export function pmMayHandle(operation: PmOperation): boolean {
  return PM_HANDLED_OPERATIONS.has(operation);
}

/** Split requested operations along the boundary; unknown or forbidden ones are escalated. */
export function applyEscalationBoundary(operations: readonly PmOperation[]): {
  pmHandles: PmOperation[];
  escalated: PmOperation[];
} {
  const unique = [...new Set(operations)];
  return {
    pmHandles: unique.filter(pmMayHandle),
    escalated: unique.filter((operation) => !pmMayHandle(operation)),
  };
}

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

export const PM_REPORT_EVENT = "pm.report";

/** Worker events that can produce a report. */
export const PM_REPORTABLE_EVENT_TYPES: ReadonlySet<string> = new Set([
  "run.completed",
  "run.failed",
  "run.stalled",
  "change.failed",
  "approval.requested",
]);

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

const KIND_LABELS: Record<PmReportKind, string> = {
  completed: "Completed",
  failed: "Failed",
  blocked: "Blocked",
  needs_decision: "Needs a decision",
};

const DISPOSITION_LABELS: Record<PmReportDisposition, string> = {
  informational: "For your information",
  decision_required: "Needs your decision",
};

function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** The first meaningful line, bounded so one report never carries a raw log. */
function firstLine(value: unknown, max = 240): string {
  const line =
    text(value)
      .split(/\r?\n/)
      .map((part) => part.trim())
      .find(Boolean) ?? "";
  return line.length > max ? `${line.slice(0, max - 1).trimEnd()}…` : line;
}

function count(value: number, noun: string): string {
  return `${value} ${noun}${value === 1 ? "" : "s"}`;
}

/**
 * The dedupe key for one event. A run reports its first terminal outcome
 * only, so a stall followed by a failure of the same run is one report.
 */
export function pmReportDedupeKey(source: Pick<PmReportSource, "type" | "payload">): string | null {
  const runId = text(source.payload.runId);
  switch (source.type) {
    case "run.completed":
    case "run.failed":
    case "run.stalled":
      return runId ? `run:${runId}` : null;
    case "change.failed":
      return runId ? `change-failed:${runId}` : null;
    case "approval.requested": {
      const approvalId = text(source.payload.approvalId);
      return approvalId ? `approval:${approvalId}` : null;
    }
    default:
      return null;
  }
}

interface Draft {
  kind: PmReportKind;
  images?: ImageOutput[];
  visualEvidence?: VisualEvidence | null;
  terse?: boolean;
  happened: string;
  means: string;
  userAction: string | null;
  operations: PmOperation[];
  attentionKey: string | null;
}

function draftFor(source: PmReportSource, subject: PmReportSubject): Draft | null {
  const p = source.payload;
  const name = `“${subject.workstreamTitle}”`;
  const runId = text(p.runId);
  switch (source.type) {
    case "run.completed": {
      const diffstat = p.diffstat as { files?: unknown; additions?: unknown; deletions?: unknown } | undefined;
      const files = typeof diffstat?.files === "number" ? diffstat.files : subject.changedFiles ?? 0;
      const shots = parseImageOutputs(p.images);
      const images = shots.length;
      const visualEvidence = parseVisualEvidence(p.visualEvidence);
      if (files === 0 && images === 0) {
        return {
          kind: "completed",
          terse: true,
          happened: `${name} finished with no changes.`,
          means: "Nothing to review.",
          userAction: null,
          operations: ["report"],
          attentionKey: null,
        };
      }
      const lines =
        typeof diffstat?.additions === "number" && typeof diffstat?.deletions === "number"
          ? ` (+${diffstat.additions} −${diffstat.deletions})`
          : "";
      const changed = [files > 0 ? `${count(files, "file")} changed${lines}` : "", images > 0 ? count(images, "screenshot") : ""]
        .filter(Boolean)
        .join(", ");
      const summary = firstLine(p.summary);
      return {
        kind: "completed",
        happened: `${name} finished: ${changed}.${summary ? ` ${summary}` : ""}`,
        means: "The change is ready for review. Nothing is merged or deployed until you do it.",
        userAction: null,
        operations: ["report", "update_plan", "review_change", "merge"],
        attentionKey: null,
        images: shots,
        visualEvidence,
      };
    }
    case "run.failed":
      return {
        kind: "failed",
        happened: `${name} failed: ${firstLine(p.error) || "the run did not complete"}.`,
        means: "The work stopped before it finished. Nothing was merged.",
        userAction: "Retry the run, or ask me to file the failure as a follow-up.",
        operations: ["report", "file_note", "propose_follow_up", "retry_run"],
        attentionKey: runId ? `run-failed:${runId}` : null,
      };
    case "run.stalled":
      return {
        kind: "blocked",
        happened: `${name} is blocked: ${firstLine(p.reason) || "the worker stopped responding"}.`,
        means: "The run cannot resume on its own.",
        userAction: "Retry the run once a runtime is available.",
        operations: ["report", "file_note", "retry_run"],
        attentionKey: runId ? `run-failed:${runId}` : null,
      };
    case "change.failed":
      return {
        kind: "failed",
        happened: `${name} finished, but its review request could not be opened: ${firstLine(p.error) || "unknown error"}.`,
        means: "The work exists on its branch but has no review request yet.",
        userAction: "Open the review request yourself, or retry the run.",
        operations: ["report", "publish_change", "retry_run"],
        attentionKey: null,
      };
    case "approval.requested": {
      const approvalId = text(p.approvalId);
      const detail = firstLine(p.detail);
      return {
        kind: "needs_decision",
        happened: `${name} is waiting for approval: ${firstLine(p.title) || "a gated action"}.`,
        means: detail ? `${detail} The worker is paused until you decide.` : "The worker is paused until you decide.",
        userAction: "Approve or deny the request.",
        operations: ["report", "approve_request"],
        attentionKey: approvalId ? `approval:${approvalId}` : null,
      };
    }
    default:
      return null;
  }
}

function step(operation: PmOperation): PmReportStep {
  return { operation, label: PM_OPERATION_LABELS[operation] };
}

export function pmReportTitle(kind: PmReportKind, disposition: PmReportDisposition): string {
  return `${DISPOSITION_LABELS[disposition]} · ${KIND_LABELS[kind]}`;
}

/** The report as plain text. A terse report is one line. */
export function pmReportText(report: Omit<PmReport, "text">): string {
  if (report.terse) return `${report.title}: ${report.happened}`;
  const lines = [`${report.title}`, report.happened, report.means];
  if (report.visualEvidence) lines.push(report.visualEvidence.text);
  if (report.userAction) lines.push(`Your action: ${report.userAction}`);
  if (report.pmHandles.some((item) => item.operation !== "report")) {
    lines.push(`I can: ${report.pmHandles.filter((item) => item.operation !== "report").map((item) => item.label).join("; ")}.`);
  }
  if (report.escalated.length > 0) {
    lines.push(`Only you can: ${report.escalated.map((item) => item.label).join("; ")}.`);
  }
  return lines.join("\n");
}

/**
 * Map one worker event to a report, or null when the event is not reportable.
 *
 * Every follow-up the report names passes through the escalation boundary, so
 * an operation outside it can only ever appear as something the user does.
 */
export function pmReportForEvent(source: PmReportSource, subject: PmReportSubject): PmReport | null {
  if (!PM_REPORTABLE_EVENT_TYPES.has(source.type)) return null;
  const dedupeKey = pmReportDedupeKey(source);
  if (!dedupeKey) return null;
  const draft = draftFor(source, subject);
  if (!draft) return null;
  const { pmHandles, escalated } = applyEscalationBoundary(draft.operations);
  const disposition: PmReportDisposition = draft.userAction ? "decision_required" : "informational";
  const report: Omit<PmReport, "text"> = {
    dedupeKey,
    kind: draft.kind,
    disposition,
    terse: draft.terse ?? false,
    title: pmReportTitle(draft.kind, disposition),
    happened: draft.happened,
    means: draft.means,
    userAction: draft.userAction,
    pmHandles: pmHandles.map(step),
    escalated: escalated.map(step),
    workstreamId: subject.workstreamId,
    workstreamTitle: subject.workstreamTitle,
    projectTaskId: subject.projectTaskId ?? null,
    runId: text(source.payload.runId) || null,
    attentionKey: draft.attentionKey,
    sourceSeq: source.seq,
    occurredAt: source.createdAt,
    images: draft.images ?? [],
    visualEvidence: draft.visualEvidence ?? null,
  };
  return { ...report, text: pmReportText(report) };
}
