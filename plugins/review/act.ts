import { ReviewDecisionRecordSchema, type ReviewDecisionRecord } from "./model";
import { routeReview } from "./route";
import type { ReviewTurnRunner } from "./agent";
import { reviewLease } from "./agent";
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

/**
 * After classification, run the review turn and carry out what the router decided.
 *
 * `agent_review` reads the diff and asks the turn for a verdict, which is fed
 * back through `routeReview`. Request-changes posts that feedback and emits
 * `ticket.ready` so a link can send the work back to engineering. A merge
 * decision is performed on the forge; any error leaves the package with a person.
 */
export async function settleReview(input: {
  record: ReviewDecisionRecord;
  projectId: string;
  payload: Record<string, unknown>;
  policy: ReviewPolicy;
  now: string;
  forge: ChangeForge;
  agent: ReviewTurnRunner;
}): Promise<{ record: ReviewDecisionRecord; extra: Array<{ type: (typeof REVIEW_EMITS)[number]; payload: Record<string, unknown> }> }> {
  let record = input.record;
  const extra: Array<{ type: (typeof REVIEW_EMITS)[number]; payload: Record<string, unknown> }> = [];
  try {
    if (record.state === "agent_review") {
      const read = await input.forge.read({ projectId: input.projectId, packageId: record.packageId, payload: input.payload });
      const verdict = await input.agent.review({
        projectId: input.projectId,
        packageId: record.packageId,
        paths: pathsOf(input.payload),
        diff: read.diff,
        risk: record.risk,
        lease: reviewLease(),
      });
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

function ciOf(payload: Record<string, unknown>): "red" | "green" | "pending" | "none" | undefined {
  const value = text(payload.ci) ?? text(payload.status);
  return value === "red" || value === "green" || value === "pending" || value === "none" ? value : undefined;
}

function clip(text: string): string {
  const trimmed = text.trim().replace(/\s+/g, " ");
  return trimmed.length <= 2000 ? trimmed : `${trimmed.slice(0, 1999)}…`;
}
