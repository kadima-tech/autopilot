import { containerFromContribution, leaseTemplate, type LeaseTemplate } from "@autopilot/contracts";
import { REVIEW_CAPABILITY, REVIEW_EMITS, REVIEW_SUBSCRIBES } from "./ids";

/**
 * The lease this container would be handed, built the same way an engineering
 * turn's lease is built: from the node container, not from a chat-surface name.
 */
export function reviewLease(): LeaseTemplate {
  const container = containerFromContribution("autopilot.review", {
    id: "agent",
    kind: "node",
    title: "Review",
    capability: REVIEW_CAPABILITY,
    subscribes: [...REVIEW_SUBSCRIBES],
    emits: [...REVIEW_EMITS],
    workspace: "scratch",
    session: "none",
    activity: "intent-only",
  });
  if (!container) throw new Error("The review container is not a valid node.");
  return leaseTemplate(container);
}

export interface ReviewTurnRequest {
  projectId: string;
  packageId: string;
  paths: string[];
  diff: string;
  risk: string;
  lease: LeaseTemplate;
}

/**
 * One review turn. A test supplies a fake. The built-in turn is
 * {@link scriptedReviewVerdict}, the same kind of deterministic double the
 * engineering node runs when no model harness is selected.
 */
export interface ReviewTurnResult {
  outcome: "approve" | "request_changes";
  summary: string;
  comments: string[];
  verified: boolean;
}

export interface ReviewTurnRunner {
  review(input: ReviewTurnRequest): Promise<ReviewTurnResult>;
}

/**
 * Read the diff and answer in the verdict shape `routeReview` consumes.
 * `verified` is true only when the diff records that the app run passed, which
 * is the scripted double's stand-in for a harness that actually ran the product.
 */
export function scriptedReviewVerdict(input: Pick<ReviewTurnRequest, "diff" | "paths" | "risk">): ReviewTurnResult {
  const unfinished = /FIXME|XXX|not implemented/i.exec(input.diff);
  if (unfinished) {
    return {
      outcome: "request_changes",
      summary: `The diff still contains "${unfinished[0]}".`,
      comments: [`Please remove \`${unfinished[0]}\` before this can pass.`],
      verified: false,
    };
  }
  const verified = /App run:\s*passed/i.test(input.diff);
  if (verified && (input.risk === "low" || input.risk === "medium")) {
    return {
      outcome: "approve",
      summary: "The diff records that the app run passed.",
      comments: [],
      verified: true,
    };
  }
  const files = input.paths.length > 0 ? input.paths.join(", ") : "the change";
  return {
    outcome: "request_changes",
    summary: "The review read the diff and did not record an app run.",
    comments: [`The review read ${files} and did not run the app, so this needs a person or a recorded app run.`],
    verified: false,
  };
}

export function scriptedReviewRunner(): ReviewTurnRunner {
  return {
    async review(input) {
      if (!input.lease.workspace) throw new Error("The review lease has no workspace.");
      return scriptedReviewVerdict(input);
    },
  };
}
