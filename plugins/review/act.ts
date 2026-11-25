import { z } from "zod";
import { ReviewDecisionRecordSchema, type ReviewDecisionRecord } from "./model";
import { routeReview } from "./route";
import type { ReviewPolicy } from "./policy";
import { REVIEW_EMITS } from "./ids";

export interface ChangeRef {
  slug: string;
  remoteUrl: string | null;
  number: number;
  sha: string | null;
}

/** The project's forge, whichever one owns the repository. */
export interface ChangeForge {
  read(input: { projectId: string; packageId: string; payload: Record<string, unknown> }): Promise<{ diff: string; change: ChangeRef }>;
  comment(change: ChangeRef, body: string): Promise<void>;
  merge(change: ChangeRef): Promise<{ sha: string | null; message: string }>;
}

/** What the worker must write to `verdict.json`. */
export const REVIEW_VERDICT_INSTRUCTIONS = [
  'Write verdict.json and no other file. Its JSON is {"outcome":"approve"|"request_changes","summary":"one paragraph","comments":["..."],"appRunPassed":true|false}.',
  "appRunPassed is true only if you ran the application and it passed. Approve only when that is true and the change is ready.",
];

const ReviewOutput = z.object({
  outcome: z.enum(["approve", "request_changes"]),
  summary: z.string().trim().min(1).max(4000),
  comments: z.array(z.string().trim().min(1).max(2000)).max(50).default([]),
  appRunPassed: z.boolean(),
});

export interface ReviewVerdictInput {
  outcome: "approve" | "request_changes";
  summary: string;
  comments: string[];
  verified: boolean;
}

/** The worker's JSON, or why it cannot be used as a verdict. */
export function verdictFromOutput(output: unknown): ReviewVerdictInput | { error: string } {
  const parsed = ReviewOutput.safeParse(output);
  if (!parsed.success) return { error: "The review finished without a readable verdict." };
  return {
    outcome: parsed.data.outcome,
    summary: parsed.data.summary,
    comments: parsed.data.comments,
    verified: parsed.data.appRunPassed,
  };
}

export interface PreparedReviewTurn {
  title: string;
  objective: string;
  instructions: string[];
  workstreamId: string | null;
}

/**
 * Read the diff and build the turn the worker will run. The caller enqueues it
 * and returns; this does not wait for a verdict.
 */
export async function prepareReviewTurn(input: {
  record: ReviewDecisionRecord;
  projectId: string;
  payload: Record<string, unknown>;
  forge: ChangeForge;
}): Promise<PreparedReviewTurn> {
  const read = await input.forge.read({ projectId: input.projectId, packageId: input.record.packageId, payload: input.payload });
  const diff = read.diff.length > 12_000 ? `${read.diff.slice(0, 12_000)}\n…(diff truncated)` : read.diff;
  return {
    title: `Review ${input.record.packageId}`,
    objective: [`Linked ticket:`, ticketText(input.payload), "", "Diff:", diff || "(empty diff)"].join("\n"),
    instructions: REVIEW_VERDICT_INSTRUCTIONS,
    workstreamId: text(input.payload.workstreamId) ?? text(input.payload.workstream_id) ?? null,
  };
}

/**
 * Feed a verdict through `routeReview`, post request-changes, and merge when
 * the router says so. Any forge error leaves the package with a person.
 */
export async function settleReview(input: {
  record: ReviewDecisionRecord;
  projectId: string;
  payload: Record<string, unknown>;
  policy: ReviewPolicy;
  now: string;
  forge: ChangeForge;
  verdict?: ReviewVerdictInput;
}): Promise<{ record: ReviewDecisionRecord; extra: Array<{ type: (typeof REVIEW_EMITS)[number]; payload: Record<string, unknown> }> }> {
  let record = input.record;
  const extra: Array<{ type: (typeof REVIEW_EMITS)[number]; payload: Record<string, unknown> }> = [];
  try {
    if (input.verdict) {
      const verdict = input.verdict;
      record = routeReview({
        projectId: input.projectId,
        policy: input.policy,
        signal: {
          kind: "verdict",
          package: packageOf(record.packageId, input.payload),
          verdict: { outcome: verdict.outcome, summary: verdict.summary, verified: verdict.verified },
        },
        prior: input.record,
        now: input.now,
        id: `${record.packageId}:verdict`,
      });
      if (record.state === "changes_requested") {
        const read = await input.forge.read({ projectId: input.projectId, packageId: record.packageId, payload: input.payload });
        const body = [verdict.summary, ...verdict.comments].filter(Boolean).join("\n\n");
        await input.forge.comment(read.change, body);
        extra.push({
          type: "ticket.ready",
          payload: {
            id: record.packageId,
            paths: pathsOf(input.payload),
            title: `Address review on ${record.packageId}`,
            objective: body,
            reason: "request_changes",
          },
        });
      }
    }
    if (record.merge) {
      const read = await input.forge.read({ projectId: input.projectId, packageId: record.packageId, payload: input.payload });
      const merged = await input.forge.merge(read.change);
      record = ReviewDecisionRecordSchema.parse({
        ...record,
        summary: clip(`${record.summary} Merged${merged.sha ? ` as ${merged.sha}` : ""}.`),
      });
    }
    return { record, extra };
  } catch (error) {
    return { record: failClosed(record, error), extra: [] };
  }
}

export function personHasIt(record: ReviewDecisionRecord, error: unknown): ReviewDecisionRecord {
  return failClosed(record, error);
}

function failClosed(record: ReviewDecisionRecord, error: unknown): ReviewDecisionRecord {
  const message = error instanceof Error ? error.message : String(error);
  return ReviewDecisionRecordSchema.parse({
    ...record,
    state: "human_review",
    action: "route_human",
    merge: false,
    verified: false,
    boardStatus: "in_review",
    summary: clip(`The review could not finish, so a person has it. ${message}`),
  });
}

function packageOf(id: string, payload: Record<string, unknown>) {
  const title = text(payload.title);
  const ci = ciOf(payload);
  return { id, paths: pathsOf(payload), ...(title ? { title } : {}), ...(ci ? { ci } : {}) };
}

function pathsOf(payload: Record<string, unknown>): string[] {
  if (!Array.isArray(payload.paths)) return [];
  return payload.paths.filter((path): path is string => typeof path === "string" && path.trim().length > 0).map((path) => path.trim());
}

function text(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function ticketText(payload: Record<string, unknown>): string {
  const parts: string[] = [];
  const title = text(payload.title);
  const objective = text(payload.objective);
  if (title) parts.push(title);
  if (objective) parts.push(objective);
  const ticket = payload.ticket;
  if (typeof ticket === "string" && ticket.trim()) parts.push(ticket.trim());
  else if (ticket && typeof ticket === "object") {
    const record = ticket as Record<string, unknown>;
    for (const key of ["title", "description", "objective"]) {
      const value = text(record[key]);
      if (value && !parts.includes(value)) parts.push(value);
    }
  }
  return parts.join("\n\n") || "No linked ticket was on the event.";
}

function ciOf(payload: Record<string, unknown>): "red" | "green" | "pending" | "none" | undefined {
  const value = text(payload.ci) ?? text(payload.status);
  return value === "red" || value === "green" || value === "pending" || value === "none" ? value : undefined;
}

function clip(text: string): string {
  const trimmed = text.trim().replace(/\s+/g, " ");
  return trimmed.length <= 2000 ? trimmed : `${trimmed.slice(0, 1999)}…`;
}
