import { z } from "zod";
import { ReviewRisk } from "./model";

/**
 * How one project classifies and routes. Missing fields take the defaults:
 * review is on, the agent may merge low and medium risk, and a change with
 * no file list fails closed to high risk. Extra rules can only raise a file
 * when they outrank the defaults; `overrides` are the explicit way to lower.
 */
export const ReviewRuleSchema = z.object({
  id: z.string().trim().min(1).max(80),
  risk: ReviewRisk,
  patterns: z.array(z.string().trim().min(1).max(200)).min(1).max(40),
  reason: z.string().trim().min(1).max(400),
});

export const ReviewOverrideSchema = z.object({
  pattern: z.string().trim().min(1).max(200),
  risk: ReviewRisk,
  reason: z.string().trim().min(1).max(400),
});

export const ReviewPolicySchema = z.object({
  enabled: z.boolean().default(true),
  autoMerge: z.boolean().default(true),
  failClosed: z.boolean().default(true),
  rules: z.array(ReviewRuleSchema).max(50).default([]),
  overrides: z.array(ReviewOverrideSchema).max(50).default([]),
});
export type ReviewPolicy = z.infer<typeof ReviewPolicySchema>;

export function defaultReviewPolicy(): ReviewPolicy {
  return ReviewPolicySchema.parse({});
}

/** Read a stored policy. A missing one is the default. A corrupt one is refused. */
export function parseReviewPolicy(value: unknown): ReviewPolicy {
  return ReviewPolicySchema.parse(value ?? {});
}
