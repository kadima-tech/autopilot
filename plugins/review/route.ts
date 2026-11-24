import {
  ReviewDecisionRecordSchema,
  ReviewSignalSchema,
  type ReviewAction,
  type ReviewDecisionRecord,
  type ReviewSignal,
  type ReviewState,
  type ReviewVerdictOutcome,
} from "./model";
import { classifyChange, type Classification } from "./classify";
import { parseReviewPolicy, type ReviewPolicy } from "./policy";

export interface RouteInput {
  projectId: string;
  policy: ReviewPolicy;
  signal: ReviewSignal;
  /** The previous step for this package, when there is one. */
  prior?: ReviewDecisionRecord | null;
  now: string;
  id: string;
}

/**
 * Decide the next review state.
 *
 * A red CI signal parks the package (`waiting_on_ci`) so a CI node can fix it
 * before anything merges. Green, or no CI report at all, lets the risk rules
 * run. High risk and a switched-off project go to `human_review` and never
 * merge. Low and medium risk go to the review agent. The agent merges only
 * when its verdict is an approval, it recorded that the app was run, the
 * project allows auto-merge, and CI is not red or still running. A person's
 * decision is recorded and does not merge: merging is the agent's action.
 * A new `package_ready` starts again, so an earlier approval does not cover
 * a new push.
 */
export function routeReview(input: RouteInput): ReviewDecisionRecord {
  const signal = ReviewSignalSchema.parse(input.signal);
  const policy = parseReviewPolicy(input.policy);
  const classification = classifyChange(signal.package.paths, policy);
  const fresh = signal.kind === "package_ready";
  const memory = fresh ? { verdict: undefined, verified: false } : remembered(input.prior);
  const verdict = signal.kind === "verdict" ? signal.verdict.outcome : signal.kind === "human" ? signal.outcome : memory.verdict;
  const verified = signal.kind === "verdict" ? signal.verdict.verified : signal.kind === "human" ? false : memory.verified;
  const ci = ciOf(signal);
  const step = decide({ signal, policy, classification, ci, verdict, verified, prior: input.prior ?? null });
  const summary = clip(step.summary);
  return ReviewDecisionRecordSchema.parse({
    id: input.id,
    projectId: input.projectId,
    packageId: signal.package.id,
    at: input.now,
    signal: signal.kind,
    risk: classification.risk,
    reasons: classification.reasons,
    state: step.state,
    action: step.action,
    summary,
    merge: step.merge,
    boardStatus: step.state === "merged" ? "done" : "in_review",
    ...(step.verdict ? { verdict: step.verdict } : {}),
    verified: step.verified,
  });
}

interface Step {
  state: ReviewState;
  action: ReviewAction;
  summary: string;
  merge: boolean;
  verdict?: ReviewVerdictOutcome;
  verified: boolean;
}

function decide(input: {
  signal: ReviewSignal;
  policy: ReviewPolicy;
  classification: Classification;
  ci: "red" | "green" | "pending" | "none";
  verdict?: ReviewVerdictOutcome;
  verified: boolean;
  prior: ReviewDecisionRecord | null;
}): Step {
  const { signal, policy, classification, ci, verdict, verified, prior } = input;
  const lead = `${classification.risk} risk. ${classification.reasons[0]?.reason ?? ""}`.trim();
  if (prior?.state === "merged" && signal.kind !== "package_ready") {
    return {
      state: "merged",
      action: "hold",
      summary: "Already merged. Later signals do not merge it again.",
      merge: false,
      ...(verdict ? { verdict } : {}),
      verified,
    };
  }
  if (ci === "red") {
    return {
      state: "waiting_on_ci",
      action: "wait_for_ci",
      summary: `${lead} CI is red, so nothing is merged. A green CI signal continues review.`,
      merge: false,
      ...(verdict ? { verdict } : {}),
      verified,
    };
  }
  if (!policy.enabled) {
    if (signal.kind === "human") return human(signal, verified);
    return {
      state: "human_review",
      action: "route_human",
      summary: `${lead} Automatic review is off for this project, so a person reviews it.`,
      merge: false,
      verified: false,
    };
  }
  if (classification.risk === "high") {
    if (signal.kind === "human") return human(signal, verified);
    return {
      state: "human_review",
      action: "route_human",
      summary: `${lead} High risk needs a person, so it is not auto-merged.`,
      merge: false,
      ...(verdict ? { verdict } : {}),
      verified,
    };
  }
  if (signal.kind === "human") return human(signal, verified);
  if (verdict === "request_changes") {
    const text = signal.kind === "verdict" ? signal.verdict.summary : "";
    return {
      state: "changes_requested",
      action: "request_changes",
      summary: `Changes requested. ${text}`.trim(),
      merge: false,
      verdict,
      verified,
    };
  }
  if (verdict === "comment") {
    const text = signal.kind === "verdict" ? signal.verdict.summary : "";
    return {
      state: "commented",
      action: "comment",
      summary: `Comment left. ${text}`.trim(),
      merge: false,
      verdict,
      verified,
    };
  }
  if (verdict === "approve") return approve({ policy, ci, verified, lead });
  return {
    state: "agent_review",
    action: "route_agent",
    summary: `${lead} Handed to the review agent, which may comment, request changes, or approve and merge.`,
    merge: false,
    verified: false,
  };
}

function approve(input: { policy: ReviewPolicy; ci: "red" | "green" | "pending" | "none"; verified: boolean; lead: string }): Step {
  const verdict = "approve" as const;
  if (!input.verified) {
    return {
      state: "human_review",
      action: "route_human",
      summary: `${input.lead} The review did not record that the app was run, so it cannot pass on its own.`,
      merge: false,
      verdict,
      verified: false,
    };
  }
  if (input.ci === "pending") {
    return {
      state: "approved",
      action: "approve",
      summary: `${input.lead} Approved. It is not merged while CI is still running.`,
      merge: false,
      verdict,
      verified: true,
    };
  }
  if (!input.policy.autoMerge) {
    return {
      state: "approved",
      action: "approve",
      summary: `${input.lead} Approved. This project does not let the review agent merge.`,
      merge: false,
      verdict,
      verified: true,
    };
  }
  return {
    state: "merged",
    action: "approve_and_merge",
    summary: `${input.lead} Approved and merged. The review ran the app, and CI is not blocking it.`,
    merge: true,
    verdict,
    verified: true,
  };
}

function human(signal: Extract<ReviewSignal, { kind: "human" }>, _verified: boolean): Step {
  if (signal.outcome === "request_changes") {
    return {
      state: "changes_requested",
      action: "request_changes",
      summary: `A person requested changes. ${signal.summary}`,
      merge: false,
      verdict: signal.outcome,
      verified: false,
    };
  }
  if (signal.outcome === "comment") {
    return {
      state: "commented",
      action: "comment",
      summary: `A person commented. ${signal.summary}`,
      merge: false,
      verdict: signal.outcome,
      verified: false,
    };
  }
  return {
    state: "approved",
    action: "approve",
    summary: `A person approved it. ${signal.summary} The review agent does not merge a person's decision.`,
    merge: false,
    verdict: "approve",
    verified: false,
  };
}

function remembered(prior?: ReviewDecisionRecord | null): { verdict?: ReviewVerdictOutcome; verified: boolean } {
  if (!prior?.verdict) return { verified: false };
  return { verdict: prior.verdict, verified: prior.verified };
}

function ciOf(signal: ReviewSignal): "red" | "green" | "pending" | "none" {
  if (signal.kind === "ci") return signal.status;
  return signal.package.ci ?? "none";
}

function clip(text: string): string {
  const trimmed = text.trim().replace(/\s+/g, " ");
  return trimmed.length <= 2000 ? trimmed : `${trimmed.slice(0, 1999)}…`;
}
