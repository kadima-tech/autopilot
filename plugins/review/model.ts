/*
 * The review decision, kept apart from workflow plumbing.
 *
 * A later change wires this into the plugin chat profile and the link
 * interpreter (refactor candidates 1 and 2). This file does not register a
 * node, add a chat surface, or follow a link. Callers pass a change and a
 * policy and get back the next state.
 */

import { z } from "zod";

export const ReviewRisk = z.enum(["low", "medium", "high"]);
export type ReviewRisk = z.infer<typeof ReviewRisk>;

export const ReviewState = z.enum([
  "agent_review",
  "human_review",
  "waiting_on_ci",
  "changes_requested",
  "commented",
  "approved",
  "merged",
]);
export type ReviewState = z.infer<typeof ReviewState>;

export const ReviewAction = z.enum([
  "route_agent",
  "route_human",
  "request_changes",
  "comment",
  "approve",
  "approve_and_merge",
  "wait_for_ci",
  "hold",
]);
export type ReviewAction = z.infer<typeof ReviewAction>;

export const ReviewSignalKind = z.enum(["package_ready", "ci", "verdict", "human"]);
export type ReviewSignalKind = z.infer<typeof ReviewSignalKind>;

/** The existing board column a review state sits on. Not a new column. */
export const ReviewBoardStatus = z.enum(["in_review", "done"]);
export type ReviewBoardStatus = z.infer<typeof ReviewBoardStatus>;

export const ReviewVerdictOutcome = z.enum(["approve", "request_changes", "comment"]);
export type ReviewVerdictOutcome = z.infer<typeof ReviewVerdictOutcome>;

export const ReviewCiStatus = z.enum(["red", "green"]);
export type ReviewCiStatus = z.infer<typeof ReviewCiStatus>;

export const ReviewCiScope = z.enum(["pull_request", "main"]);
export type ReviewCiScope = z.infer<typeof ReviewCiScope>;

/** CI as the caller knows it. `none` means the caller did not report any. */
export const ReviewPackageCi = z.enum(["red", "green", "pending", "none"]);
export type ReviewPackageCi = z.infer<typeof ReviewPackageCi>;

export const ReviewReasonSchema = z.object({
  ruleId: z.string().trim().min(1).max(80),
  risk: ReviewRisk,
  reason: z.string().trim().min(1).max(400),
  paths: z.array(z.string().trim().min(1).max(400)).max(200),
});
export type ReviewReason = z.infer<typeof ReviewReasonSchema>;

/** One changed work package: a pull request, or the branch that will become one. */
export const ReviewWorkPackageSchema = z.object({
  id: z.string().trim().min(1).max(120),
  title: z.string().trim().min(1).max(300).optional(),
  paths: z.array(z.string().trim().min(1).max(400)).max(500),
  ci: ReviewPackageCi.optional(),
});
export type ReviewWorkPackage = z.infer<typeof ReviewWorkPackageSchema>;

/**
 * What the review agent concluded. `verified` means it ran the product and
 * checked the change. An approval that does not say so cannot merge.
 */
export const ReviewVerdictSchema = z.object({
  outcome: ReviewVerdictOutcome,
  summary: z.string().trim().min(1).max(4000),
  verified: z.boolean(),
});
export type ReviewVerdict = z.infer<typeof ReviewVerdictSchema>;

/**
 * What a neighbour can hand this module. `ci` is the shape a CI responder
 * would send once the link interpreter exists. Red parks the package; green
 * lets the risk rules continue.
 */
export const ReviewSignalSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("package_ready"), package: ReviewWorkPackageSchema }),
  z.object({
    kind: z.literal("ci"),
    status: ReviewCiStatus,
    scope: ReviewCiScope,
    package: ReviewWorkPackageSchema,
  }),
  z.object({ kind: z.literal("verdict"), package: ReviewWorkPackageSchema, verdict: ReviewVerdictSchema }),
  z.object({
    kind: z.literal("human"),
    package: ReviewWorkPackageSchema,
    outcome: ReviewVerdictOutcome,
    summary: z.string().trim().min(1).max(4000),
  }),
]);
export type ReviewSignal = z.infer<typeof ReviewSignalSchema>;

/**
 * One auditable step. `merge` is true only when this step itself merges.
 * `human_review` stays on the existing `in_review` board status.
 */
export const ReviewDecisionRecordSchema = z.object({
  id: z.string().trim().min(1).max(140),
  projectId: z.string().trim().min(1).max(80),
  packageId: z.string().trim().min(1).max(120),
  at: z.string().trim().min(1).max(40),
  signal: ReviewSignalKind,
  risk: ReviewRisk,
  reasons: z.array(ReviewReasonSchema).max(50),
  state: ReviewState,
  action: ReviewAction,
  summary: z.string().trim().min(1).max(2000),
  merge: z.boolean(),
  boardStatus: ReviewBoardStatus,
  verdict: ReviewVerdictOutcome.optional(),
  verified: z.boolean(),
  /** The workflow event that produced this step, when one did. */
  event: z.string().trim().min(1).max(80).optional(),
});
export type ReviewDecisionRecord = z.infer<typeof ReviewDecisionRecordSchema>;
