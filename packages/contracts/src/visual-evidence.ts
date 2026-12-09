import { z } from "zod";

/*
 * Whether a finished run owes the user a screenshot, and whether it delivered.
 *
 * A run that changes something the user can see should end with visual
 * evidence of the result. This module is the one place that decides, from the
 * paths a run changed, whether the change is visual, and that words the
 * outcome. The API records the decision on `run.completed`; the PM report and
 * the task read that record instead of re-deciding, so the two surfaces can
 * never disagree about whether a screenshot was expected.
 *
 * The decision is a heuristic over paths, deliberately conservative about what
 * it calls non-visual: documentation, tests and lockfiles never count. A
 * screenshot the agent published is itself evidence that it judged the change
 * visual, so a change the heuristic misses is still treated as visual when one
 * was attached.
 */

export const VisualEvidenceStatus = z.enum([
  /** A visual change with at least one screenshot attached. */
  "attached",
  /** A visual change without a screenshot: the evidence is missing. */
  "missing",
  /** The change has no user-visible effect; no screenshot is expected. */
  "not_visual",
  /** The run changed nothing; nothing is attached. */
  "no_changes",
]);
export type VisualEvidenceStatus = z.infer<typeof VisualEvidenceStatus>;

export const VisualEvidence = z.object({
  status: VisualEvidenceStatus,
  visual: z.boolean(),
  /** Changed paths that made the change visual (bounded), for the record. */
  visualPaths: z.array(z.string()).default([]),
  /** Screenshots attached to the run. */
  images: z.number().int().nonnegative().default(0),
  /** Why capture was not possible, as the agent reported it. */
  captureNote: z.string().default(""),
  /** The outcome as one sentence, shown on the report and the task. */
  text: z.string(),
});
export type VisualEvidence = z.infer<typeof VisualEvidence>;
