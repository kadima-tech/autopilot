/*
 * What the technical debt plugin records.
 *
 * A debt agent writes `debt.json` (`DebtOutputSchema`). The plugin turns each
 * finding into an item (`DebtItemSchema`) that outlives the turn, and each
 * turn into a check (`DebtCheckSchema`), so a run that found nothing still
 * says it looked.
 */

import { z } from "zod";

export const DebtPriority = z.enum(["critical", "high", "medium", "low"]);
export type DebtPriority = z.infer<typeof DebtPriority>;

/** Where a finding came from: a shortcut the agent took, debt in the change, or debt already in the codebase. */
export const DebtOrigin = z.enum(["shortcut", "code_change", "existing"]);
export type DebtOrigin = z.infer<typeof DebtOrigin>;

export const DebtStatus = z.enum(["open", "solving", "done", "dismissed"]);
export type DebtStatus = z.infer<typeof DebtStatus>;

/** One finding as the agent writes it. */
export const DebtFindingSchema = z.object({
  title: z.string().trim().min(1).max(200),
  description: z.string().trim().min(1).max(2000),
  /** A file path, a directory or an area of the product. */
  location: z.string().trim().min(1).max(400),
  whyItMatters: z.string().trim().min(1).max(1000),
  priority: DebtPriority,
  origin: DebtOrigin.optional(),
});
export type DebtFinding = z.infer<typeof DebtFindingSchema>;

/**
 * The agent's `debt.json`. `checked` is true when it did read what it was
 * given; an empty `findings` with `checked` true is a clean check. Anything it
 * could not read goes in `couldNotInspect`, and it then says `checked: false`
 * when it could read nothing at all.
 */
export const DebtOutputSchema = z.object({
  checked: z.boolean(),
  summary: z.string().trim().min(1).max(2000),
  findings: z.array(DebtFindingSchema).max(30).default([]),
  couldNotInspect: z.array(z.string().trim().min(1).max(400)).max(20).default([]),
});
export type DebtOutput = z.infer<typeof DebtOutputSchema>;

/** Where an item or check came from, and the ticket and run to link back to when there is one. */
export const DebtSourceSchema = z.object({
  kind: z.enum(["merge", "scan"]),
  turnId: z.string().min(1).max(80),
  workstreamId: z.string().max(80).optional(),
  taskId: z.string().max(80).optional(),
  title: z.string().max(300).optional(),
  number: z.number().int().optional(),
  url: z.string().max(500).optional(),
});
export type DebtSource = z.infer<typeof DebtSourceSchema>;

/** What the Project Lead asked the user, and what the user said. */
export const DebtProposalSchema = z.object({
  kind: z.enum(["solve", "prioritise"]),
  question: z.string().max(1000),
  /** The planning conversation the question was put in. */
  conversationId: z.string().max(80),
  /** The newest event of that conversation when it was asked; the user's answer is a later message. */
  askedAfterSeq: z.number().int(),
  askedAt: z.string(),
  /** For prioritise: the priority proposed. */
  priority: DebtPriority.optional(),
  answeredAt: z.string().optional(),
});
export type DebtProposal = z.infer<typeof DebtProposalSchema>;

export const DebtItemSchema = DebtFindingSchema.extend({
  id: z.string().min(1).max(80),
  projectId: z.string().min(1).max(80),
  origin: DebtOrigin,
  status: DebtStatus,
  source: DebtSourceSchema,
  createdAt: z.string(),
  updatedAt: z.string(),
  /** The ticket or workstream started to solve it, once the user agreed. */
  ticketId: z.string().max(80).optional(),
  workstreamId: z.string().max(80).optional(),
  proposal: DebtProposalSchema.optional(),
});
export type DebtItem = z.infer<typeof DebtItemSchema>;

export const DebtCheckSchema = z.object({
  id: z.string().min(1).max(80),
  projectId: z.string().min(1).max(80),
  kind: z.enum(["merge", "scan"]),
  /** `checked`: it read what it was given. `incomplete`: it read some. `failed`: it did not run to an answer. */
  state: z.enum(["checked", "incomplete", "failed"]),
  summary: z.string().max(2000),
  found: z.number().int(),
  couldNotInspect: z.array(z.string()).default([]),
  source: DebtSourceSchema,
  at: z.string(),
});
export type DebtCheck = z.infer<typeof DebtCheckSchema>;

export const PRIORITY_RANK: Record<DebtPriority, number> = { critical: 0, high: 1, medium: 2, low: 3 };
