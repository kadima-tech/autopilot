import { z } from "zod";
import type { ProjectNoteStatus, ProjectNoteTicketLink } from "./index";
import type { BreakoutNote, BreakoutParent, BreakoutSummary, BreakoutView } from "./breakout";

export const PlanningSettingsSchema = z.object({
  autonomy: z.enum(["review", "board", "delegate"]).default("review"),
  workerAdapter: z.string().max(80).optional(),
  workerModel: z.string().max(160).optional(),
  adapter: z.string().max(80).optional(),
  model: z.string().max(160).optional(),
  instructions: z.string().max(6000).optional(),
  maxWorkers: z.number().int().min(1).max(8).default(2),
});
export type PlanningSettings = z.infer<typeof PlanningSettingsSchema>;
export const PlanningFocusSchema = z.object({
  panel: z.enum(["plan", "board", "workers", "task", "decision"]),
  taskId: z.string().min(1).max(120).optional(),
  workstreamId: z.string().min(1).max(120).optional(),
  actionId: z.string().min(1).max(120).optional(),
  reason: z.string().trim().min(1).max(500),
}).refine(v => v.panel !== "task" || Boolean(v.taskId), "A task panel requires taskId");
export type PlanningFocus = z.infer<typeof PlanningFocusSchema>;

/**
 * The design decision a PM records while planning a ticket.
 *
 * It is deliberately a decision, not a design ticket: approval creates the
 * feature, and only the existing Needs design path creates the one linked
 * design ticket. The reason is recorded so "not required" is a reviewable
 * decision rather than a missing field.
 */
export const DesignDecisionSchema = z.enum(["required", "not_required"]);
export type DesignDecision = z.infer<typeof DesignDecisionSchema>;
export const DESIGN_DECISION_HEADING = "## Design decision";
export const DESIGN_DECISION_MAX_REASON = 2000;

/** The human-readable decision recorded on the feature ticket. */
export function designDecisionNote(decision: DesignDecision, reason: string): string {
  const verdict = decision === "required" ? "Required" : "Not required";
  return [DESIGN_DECISION_HEADING, "", `${verdict} — ${reason.trim()}`].join("\n");
}

/**
 * Put the latest design decision on a ticket objective without duplicating an
 * older one. The reserved section is always written last, so replacing the tail
 * is enough and human-written objective text above it is preserved.
 */
export function withDesignDecision(
  objective: string,
  decision: DesignDecision,
  reason: string,
): string {
  const base = objective.replace(/(?:^|\n\n)## Design decision\n[\s\S]*$/, "").trim();
  const note = designDecisionNote(decision, reason);
  return base ? `${base}\n\n${note}` : note;
}

/** A decision is only meaningful with a reason; older proposals had neither. */
function validateDesignDecision(
  value: { designDecision?: DesignDecision; designReason?: string },
  ctx: { addIssue: (issue: { code: "custom"; path: string[]; message: string }) => void },
): void {
  if (value.designDecision === undefined && value.designReason === undefined) return;
  if (!value.designDecision) {
    ctx.addIssue({
      code: "custom",
      path: ["designDecision"],
      message: "A design decision is required when a reason is recorded.",
    });
  }
  if (!value.designReason?.trim()) {
    ctx.addIssue({
      code: "custom",
      path: ["designReason"],
      message: "Explain why design is or is not required.",
    });
  }
}

const PlanningActionBase = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("create_task"), title: z.string().trim().min(1).max(300), objective: z.string().max(30000).default(""), status: z.enum(["backlog", "planned"]).default("backlog"), designDecision: DesignDecisionSchema.optional(), designReason: z.string().trim().min(1).max(DESIGN_DECISION_MAX_REASON).optional() }),
  z.object({ kind: z.literal("update_task"), taskId: z.string().min(1), title: z.string().trim().min(1).max(300).optional(), objective: z.string().max(30000).optional(), status: z.enum(["backlog", "planned", "in_progress", "in_review", "done", "cancelled"]).optional(), designDecision: DesignDecisionSchema.optional(), designReason: z.string().trim().min(1).max(DESIGN_DECISION_MAX_REASON).optional() }),
  z.object({ kind: z.literal("delegate"), taskId: z.string().min(1), objective: z.string().trim().min(1).max(30000), repoId: z.string().optional(), risk: z.enum(["low", "medium", "high", "critical"]).default("low") }),
  /**
   * One high-level ticket proposed from one rough note in a refinement session.
   *
   * `intent: "update"` is what a promoted note offers on re-refinement: it
   * updates the already-linked ticket instead of silently creating a duplicate.
   * The action lives in planning_actions like every other PM proposal, so a
   * refinement session has no parallel proposal store.
   *
   * The design fields are optional here only so a pending proposal written
   * before this decision existed can still be parsed and applied. New
   * proposals always carry both because RefineNoteProposalSchema requires them.
   */
  z.object({
    kind: z.literal("refine_note"),
    sessionId: z.string().min(1),
    noteId: z.string().min(1),
    intent: z.enum(["create", "update"]).default("create"),
    /** Required for an update proposal; must be linked to the source note. */
    targetTaskId: z.string().min(1).optional(),
    title: z.string().trim().min(1, "A ticket title is required").max(300),
    outcome: z.string().trim().min(1, "An outcome is required").max(30000),
    boundaries: z.string().trim().min(1, "Boundaries are required").max(30000),
    acceptanceCriteria: z
      .string()
      .trim()
      .min(1, "Acceptance criteria are required")
      .max(30000),
    status: z.enum(["backlog", "planned"]).default("backlog"),
    designDecision: DesignDecisionSchema.optional(),
    designReason: z.string().trim().min(1).max(DESIGN_DECISION_MAX_REASON).optional(),
  }),
]);
export const PlanningActionSchema = PlanningActionBase.superRefine((value, ctx) => {
  if ("designDecision" in value) validateDesignDecision(value, ctx);
});
export type PlanningActionInput = z.infer<typeof PlanningActionSchema>;
export type RefineNoteAction = Extract<PlanningActionInput, { kind: "refine_note" }>;

/** The note fields a PM proposes as one high-level ticket. */
export const RefineNoteProposalSchema = z.object({
  noteId: z.string().min(1),
  intent: z.enum(["create", "update"]).default("create"),
  targetTaskId: z.string().min(1).optional(),
  title: z.string().trim().min(1, "A ticket title is required").max(300),
  outcome: z.string().trim().min(1, "An outcome is required").max(30000),
  boundaries: z.string().trim().min(1, "Boundaries are required").max(30000),
  acceptanceCriteria: z
    .string()
    .trim()
    .min(1, "Acceptance criteria are required")
    .max(30000),
  status: z.enum(["backlog", "planned"]).default("backlog"),
  /** Required for every new proposal; visible before approval. */
  designDecision: DesignDecisionSchema,
  designReason: z
    .string()
    .trim()
    .min(1, "Explain why design is or is not required")
    .max(DESIGN_DECISION_MAX_REASON),
});
export type RefineNoteProposalInput = z.infer<typeof RefineNoteProposalSchema>;

/** The ticket objective carries the high-level proposal; never implementation steps. */
export function refinementTicketObjective(input: {
  outcome: string;
  boundaries: string;
  acceptanceCriteria: string;
  designDecision?: DesignDecision;
  designReason?: string;
}): string {
  const objective = [
    "## Outcome",
    input.outcome.trim(),
    "",
    "## Boundaries",
    input.boundaries.trim(),
    "",
    "## Acceptance criteria",
    input.acceptanceCriteria.trim(),
  ].join("\n");
  return input.designDecision && input.designReason
    ? withDesignDecision(objective, input.designDecision, input.designReason)
    : objective;
}
/**
 * Who originated a planning surface. MCP conversations are visible approval
 * surfaces, not a second PM. A breakout is a focused conversation linked to one
 * PM conversation; it never nests inside another breakout.
 */
export type PlanningConversationKind = "pm" | "mcp" | "breakout";
export interface PlanningConversation { id: string; projectId: string; title: string; updatedAt: string; kind?: PlanningConversationKind; parentConversationId?: string | null }
export interface PlanningEvent { seq: number; turnId: string | null; type: string; payload: Record<string, any>; createdAt: string }
/** A named external client that proposed an action, retained on the action row. */
export interface PlanningActor { kind: "mcp" | "system"; id: string; name: string }
/** A superseded proposal is retained for audit, but is never live or approvable. */
export interface PlanningAction { id: string; conversationId: string; action: PlanningActionInput; reason: string; status: "pending" | "applying" | "applied" | "failed" | "dismissed" | "superseded"; result: Record<string, any> | null; createdAt: string; actor?: PlanningActor | null }
export interface PlanningTurn { id: string; status: "queued" | "running" | "completed" | "failed" | "cancelled"; adapter: string; /** Model this turn was recorded with. */ model: string; error: string | null }
export interface PlanningPlan { body: string; revision: number; updatedAt: string }
export interface PlanningDetail {
  plan: PlanningPlan | null;
  conversation: PlanningConversation;
  events: PlanningEvent[];
  hasMoreEvents?: boolean;
  actions: PlanningAction[];
  refinements: NoteRefinementSession[];
  turn: PlanningTurn | null;
  settings: PlanningSettings;
  /** Set only when this conversation is a breakout. */
  breakout?: BreakoutView | null;
  /** The PM conversation a breakout belongs to. */
  parent?: BreakoutParent | null;
  /** Breakouts opened from a PM conversation, newest first. */
  breakouts?: BreakoutSummary[];
  /** Notes the breakout filed, as candidate findings for its return. */
  breakoutNotes?: BreakoutNote[];
  /** Ticket proposals already returned from a breakout to this PM thread. */
  returnedProposals?: PlanningAction[];
}

/** One note's state inside a refinement session. */
export interface NoteRefinementItem {
  noteId: string;
  title: string;
  noteStatus: ProjectNoteStatus;
  state: "proposed" | "dismissed" | "promoted";
  /** Why the note was dismissed from this refinement session. */
  reason: string;
  /** Tickets this note already produced, if it was promoted earlier. */
  producedTickets: ProjectNoteTicketLink[];
  proposals: NoteRefinementProposal[];
}

/** A proposal pointer; the full action stays in the planning_actions ledger. */
export interface NoteRefinementProposal {
  actionId: string;
  intent: "create" | "update";
  title: string;
  status: PlanningAction["status"];
  taskId: string | null;
}

/** A refinement session as the conversation renders it after a reload. */
export interface NoteRefinementSession {
  id: string;
  projectId: string;
  conversationId: string;
  status: "open" | "completed";
  notes: NoteRefinementItem[];
  createdAt: string;
  updatedAt: string;
}

/**
 * Harness file readers cap a single line (Claude Code and DSH both cut at
 * 2,000 characters) and replace the rest with a truncation marker. A PM
 * snapshot is mostly JSON, so one long plan body or message would hide every
 * field after it and make the PM fetch live context instead of planning.
 */
export const PLANNING_CONTEXT_MAX_LINE_LENGTH = 2_000;

/**
 * Break lines longer than `max` while preserving every character.
 *
 * A snapshot is read as text rather than parsed back into JSON, so wrapping is
 * safe. Breaking near whitespace keeps JSON keys and prose readable; a value
 * with no break point (a long URL or token) is split at the limit.
 */
export function wrapPlanningContext(text: string, max = PLANNING_CONTEXT_MAX_LINE_LENGTH): string {
  const width = Math.max(2, Math.floor(max));
  return text
    .split("\n")
    .flatMap((line) => {
      if (line.length <= width) return [line];
      const lines: string[] = [];
      let rest = line;
      while (rest.length > width) {
        const space = rest.lastIndexOf(" ", width - 1);
        let cut = space > width / 2 ? space + 1 : width;
        // Do not split a surrogate pair: the file is UTF-8, so half a pair
        // would be written as a replacement character and lose content.
        const before = rest.charCodeAt(cut - 1);
        const after = rest.charCodeAt(cut);
        if (before >= 0xd800 && before <= 0xdbff && after >= 0xdc00 && after <= 0xdfff) cut -= 1;
        lines.push(rest.slice(0, cut));
        rest = rest.slice(cut);
      }
      lines.push(rest);
      return lines;
    })
    .join("\n");
}
