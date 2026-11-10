import { z } from "zod";
import type { ProjectNoteStatus, ProjectNoteTicketLink } from "./index";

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
export const PlanningActionSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("create_task"), title: z.string().trim().min(1).max(300), objective: z.string().max(30000).default(""), status: z.enum(["backlog", "planned"]).default("backlog") }),
  z.object({ kind: z.literal("update_task"), taskId: z.string().min(1), title: z.string().trim().min(1).max(300).optional(), objective: z.string().max(30000).optional(), status: z.enum(["backlog", "planned", "in_progress", "in_review", "done", "cancelled"]).optional() }),
  z.object({ kind: z.literal("delegate"), taskId: z.string().min(1), objective: z.string().trim().min(1).max(30000), repoId: z.string().optional(), risk: z.enum(["low", "medium", "high", "critical"]).default("low") }),
  /**
   * One high-level ticket proposed from one rough note in a refinement session.
   *
   * `intent: "update"` is what a promoted note offers on re-refinement: it
   * updates the already-linked ticket instead of silently creating a duplicate.
   * The action lives in planning_actions like every other PM proposal, so a
   * refinement session has no parallel proposal store.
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
  }),
]);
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
});
export type RefineNoteProposalInput = z.infer<typeof RefineNoteProposalSchema>;

/** The ticket objective carries the high-level proposal; never implementation steps. */
export function refinementTicketObjective(input: {
  outcome: string;
  boundaries: string;
  acceptanceCriteria: string;
}): string {
  return [
    "## Outcome",
    input.outcome.trim(),
    "",
    "## Boundaries",
    input.boundaries.trim(),
    "",
    "## Acceptance criteria",
    input.acceptanceCriteria.trim(),
  ].join("\n");
}
/** Who originated a planning surface. MCP conversations are visible approval surfaces, not a second PM. */
export type PlanningConversationKind = "pm" | "mcp";
export interface PlanningConversation { id: string; projectId: string; title: string; updatedAt: string; kind?: PlanningConversationKind }
export interface PlanningEvent { seq: number; turnId: string | null; type: string; payload: Record<string, any>; createdAt: string }
/** A named external client that proposed an action, retained on the action row. */
export interface PlanningActor { kind: "mcp" | "system"; id: string; name: string }
/** A superseded proposal is retained for audit, but is never live or approvable. */
export interface PlanningAction { id: string; conversationId: string; action: PlanningActionInput; reason: string; status: "pending" | "applying" | "applied" | "failed" | "dismissed" | "superseded"; result: Record<string, any> | null; createdAt: string; actor?: PlanningActor | null }
export interface PlanningTurn { id: string; status: "queued" | "running" | "completed" | "failed" | "cancelled"; adapter: string; error: string | null }
export interface PlanningPlan { body: string; revision: number; updatedAt: string }
export interface PlanningDetail { plan: PlanningPlan | null; conversation: PlanningConversation; events: PlanningEvent[]; hasMoreEvents?: boolean; actions: PlanningAction[]; refinements: NoteRefinementSession[]; turn: PlanningTurn | null; settings: PlanningSettings }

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
