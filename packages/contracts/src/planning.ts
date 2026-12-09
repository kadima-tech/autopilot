import { z } from "zod";
import type { ProjectNoteStatus, ProjectNoteTicketLink } from "./index";
import { DISCOVERY_PACKAGES_MAX, DiscoveryPackageSchema, UserConstraintsSchema } from "./discovery";
import { APPLICATION_NAME_MAX, applicationIdSchema } from "./applications";
import { PROJECT_MCP_NAME_MAX, ProjectMcpFieldsSchema } from "./project-mcps";

export const PlanningSettingsSchema = z.object({
  autonomy: z.enum(["review", "board", "delegate"]).default("review"),
  workerAdapter: z.string().max(80).optional(),
  workerModel: z.string().max(160).optional(),
  adapter: z.string().max(80).optional(),
  model: z.string().max(160).optional(),
  instructions: z.string().max(6000).optional(),
  /**
   * No longer enforced: a project may use every agent slot its computers offer
   * ("Agents at once"). Kept so saved settings still parse and round-trip.
   */
  maxWorkers: z.number().int().min(1).max(8).default(2),
  /** Continue a run that stopped on a usage limit once the limit resets. Off: it stays paused for a manual resume. */
  autoContinue: z.boolean().default(true),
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

export const RepositoryVisibilitySchema = z.enum(["private", "public"]);
export type RepositoryVisibility = z.infer<typeof RepositoryVisibilitySchema>;

/**
 * The workstream a PM workstream action names. `workstreamTitle` is filled by
 * the control plane when the action is proposed, so the approval card names it.
 */
const WorkstreamTarget = { workstreamId: z.string().min(1), workstreamTitle: z.string().max(300).optional() };

const PlanningActionBase = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("create_task"), title: z.string().trim().min(1).max(300), objective: z.string().max(30000).default(""), status: z.enum(["backlog", "planned"]).default("backlog"), applicationId: applicationIdSchema().optional(), designDecision: DesignDecisionSchema.optional(), designReason: z.string().trim().min(1).max(DESIGN_DECISION_MAX_REASON).optional() }),
  z.object({ kind: z.literal("update_task"), taskId: z.string().min(1), title: z.string().trim().min(1).max(300).optional(), objective: z.string().max(30000).optional(), status: z.enum(["backlog", "planned", "in_progress", "in_review", "done", "cancelled"]).optional(), applicationId: applicationIdSchema().nullable().optional(), designDecision: DesignDecisionSchema.optional(), designReason: z.string().trim().min(1).max(DESIGN_DECISION_MAX_REASON).optional() }),
  z.object({
    kind: z.literal("delegate"),
    taskId: z.string().min(1),
    objective: z.string().trim().min(1).max(30000),
    /**
     * Constraints the user stated in the conversation (for example "no
     * database operations by hand"), each quoted exactly as they said it.
     * They are carried verbatim into the worker's brief, and discovery marks
     * an approach that breaks one.
     */
    constraints: UserConstraintsSchema.default([]),
    repoId: z.string().optional(),
    risk: z.enum(["low", "medium", "high", "critical"]).default("low"),
    /**
     * An explicit worker harness/account/model for this delegation. Omitted
     * means the ticket's saved choice, then the project's worker default.
     */
    adapter: z.string().trim().min(1).max(80).optional(),
    model: z.string().trim().min(1).max(160).optional(),
    profileId: z.string().trim().min(1).max(120).optional(),
  }),
  /**
   * Link a repository the project's connected forge account can already see.
   * The control plane fills the optional fields from the forge when the action
   * is proposed, so the approval names exactly what will be linked.
   */
  z.object({ kind: z.literal("add_repository"), forge: z.string().trim().min(1).max(80), fullName: z.string().trim().min(1).max(200), name: z.string().trim().min(1).max(200).optional(), remoteUrl: z.string().trim().min(1).max(500).optional(), defaultBranch: z.string().trim().min(1).max(200).optional(), visibility: RepositoryVisibilitySchema.optional() }),
  /** Create a new repository on the connected forge account, then link it. */
  z.object({ kind: z.literal("create_repository"), forge: z.string().trim().min(1).max(80), owner: z.string().trim().min(1).max(100).optional(), name: z.string().trim().min(1).max(100), visibility: RepositoryVisibilitySchema, description: z.string().trim().min(1).max(350).optional() }),
  /**
   * Add, rename, relink or remove one of the project's applications. With no
   * `applicationId`, `name` adds a new one; `repoId` names the project
   * repository it lives in (null unlinks). Linking a repository or removing an
   * application always waits for the user's approval. `applicationName` is
   * filled by the control plane when it is proposed, so the card names it.
   */
  z.object({
    kind: z.literal("save_application"),
    applicationId: applicationIdSchema().optional(),
    name: z.string().trim().min(1).max(APPLICATION_NAME_MAX).optional(),
    repoId: z.string().trim().min(1).max(64).nullable().optional(),
    remove: z.boolean().optional(),
    applicationName: z.string().max(APPLICATION_NAME_MAX).optional(),
    repoName: z.string().max(200).optional(),
  }),
  /**
   * Archive one of the project's workstreams, as its header's Archive does.
   * Archiving is reversible and keeps the branch. `workstreamTitle` is filled
   * by the control plane when the action is proposed, so the card names it.
   */
  z.object({ kind: z.literal("archive_workstream"), ...WorkstreamTarget }),
  /** Restore an archived workstream, as the archive list's Unarchive does. */
  z.object({ kind: z.literal("unarchive_workstream"), ...WorkstreamTarget }),
  /** Stop the workstream's run in progress, as its Cancel does. The branch and the work so far stay. */
  z.object({ kind: z.literal("stop_workstream"), ...WorkstreamTarget }),
  /** Retry or resume the workstream's failed, cancelled, stalled or paused run, as its Retry does. */
  z.object({ kind: z.literal("retry_workstream"), ...WorkstreamTarget }),
  /**
   * Continue in a new workstream seeded with this one's transcript, as its
   * "Continue in new workstream" does; the source is archived. The harness,
   * model or account may change, often the point of starting over; omitted
   * keeps the last run's.
   */
  z.object({
    kind: z.literal("fork_workstream"),
    ...WorkstreamTarget,
    adapter: z.string().trim().min(1).max(80).optional(),
    model: z.string().trim().min(1).max(160).optional(),
    profileId: z.string().trim().min(1).max(120).optional(),
  }),
  /** Start a follow-up run that brings the latest base in and resolves the change request's conflicts. */
  z.object({ kind: z.literal("fix_workstream_conflicts"), ...WorkstreamTarget }),
  /**
   * Reply in one of the project's workstreams: answer the worker's question or
   * send it a follow-up. It is delivered like a message typed in that
   * workstream (queued behind a running turn). It never resolves a tool
   * approval; those stay with the user.
   */
  z.object({ kind: z.literal("message_workstream"), ...WorkstreamTarget, text: z.string().trim().min(1).max(30000) }),
  /**
   * Start a read-only investigation engineer for evidence the PM cannot get
   * itself (production errors, service logs, repository state). It runs as a
   * workstream with no branch, checkout or change request; its findings report
   * returns to this conversation as a message that starts a turn. It starts a
   * worker, so it follows the worker-start rules and the worker limit.
   */
  z.object({
    kind: z.literal("start_investigation"),
    question: z.string().trim().min(1).max(20000),
    /** Where to look and what is out of bounds; optional. */
    scope: z.string().trim().min(1).max(10000).optional(),
    /** A short name for the workstream; derived from the question when omitted. */
    title: z.string().trim().min(1).max(300).optional(),
    /**
     * The computer (name or id) to run on, when the evidence needs a tool or
     * login only that computer has (a cloud CLI, say). Default: any computer.
     */
    computer: z.string().trim().min(1).max(200).optional(),
    /** Filled by the control plane from `computer`. */
    runtimeId: z.string().min(1).max(120).optional(),
    /**
     * An explicit harness, model and account for the investigation, as
     * delegate takes them from context.harnesses. Omitted means the project's
     * worker default, then normal routing; `model` and `profileId` need
     * `adapter`. An unavailable choice fails the action with its reason.
     */
    adapter: z.string().trim().min(1).max(80).optional(),
    model: z.string().trim().min(1).max(160).optional(),
    profileId: z.string().trim().min(1).max(120).optional(),
  }),
  /**
   * Resolve an open discovery on one of the project's tickets: split it into
   * the packages (as suggested or adjusted), or accept the risk and continue.
   * `taskTitle` is filled by the control plane when the action is proposed, so
   * the approval card names the ticket.
   */
  z.object({
    kind: z.literal("decide_discovery"),
    taskId: z.string().min(1),
    decision: z.enum(["split", "accept_risk"]),
    /** For a split: the packages to create. Empty means the suggested ones. */
    packages: z.array(DiscoveryPackageSchema).max(DISCOVERY_PACKAGES_MAX).default([]),
    taskTitle: z.string().max(300).optional(),
  }),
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
  /**
   * Add (no `mcpId`) or change one of the project's MCP servers and which
   * agents may use it: the same configuration the MCPs tab saves. Credentials
   * are never part of it; once applied, each missing one is asked for through
   * the protected reply in this conversation.
   */
  z.object({ kind: z.literal("save_mcp"), mcpId: z.string().min(1).optional(), ...ProjectMcpFieldsSchema.shape }),
  /** Remove one of the project's MCP servers. `mcpName` is filled when it is proposed. */
  z.object({ kind: z.literal("remove_mcp"), mcpId: z.string().min(1), mcpName: z.string().max(PROJECT_MCP_NAME_MAX).optional() }),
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
/** Who originated a planning surface. MCP conversations are visible approval surfaces, not a second PM. */
/** `canvas` is the design canvas's own agent: a project conversation outside the PM's threads. */
/** `agent` is where the PM answers another agent's questions (agent-threads.ts); it is never listed. */
export type PlanningConversationKind = "pm" | "mcp" | "breakout" | "canvas" | "agent";
export interface PlanningConversation { id: string; projectId: string; title: string; updatedAt: string; kind?: PlanningConversationKind }

/**
 * A breakout is a second conversation inside the same project, not a second
 * project. It always names the PM conversation that opened it, and it returns
 * findings through the existing note and planning-action stores.
 *
 * `open` means the focused conversation is still working. `closed` means the
 * breakout works refinement sessions and every one is complete; replying in
 * it reopens them, as a follow-up reopens a finished workstream. `returned`
 * means the user reviewed the compact return dialog and sent a summary back
 * to the PM thread; the breakout stays readable and findable afterwards.
 */
export type PlanningBreakoutStatus = "open" | "closed" | "returned";
export const BreakoutOpenSchema = z.object({
  title: z.string().trim().min(1, "Give the breakout a title").max(160),
  problem: z.string().trim().min(1, "Describe the problem to focus on").max(10000),
});
export type BreakoutOpenInput = z.infer<typeof BreakoutOpenSchema>;
export const BreakoutReturnSchema = z.object({
  summary: z.string().trim().min(1, "Write a summary before returning findings").max(30000),
  noteIds: z.array(z.string().min(1).max(120)).max(100).default([]),
  actionIds: z.array(z.string().min(1).max(120)).max(100).default([]),
});
export type BreakoutReturnInput = z.infer<typeof BreakoutReturnSchema>;
export interface PlanningBreakout {
  id: string;
  projectId: string;
  parentConversationId: string;
  /** The PM thread title, so a breakout list never relies on the caller's cache. */
  parentConversationTitle: string;
  conversationId: string;
  title: string;
  problem: string;
  status: PlanningBreakoutStatus;
  summary: string | null;
  /** Notes selected in the return dialog; always in the project's note store. */
  noteIds: string[];
  /** Pending ticket proposals selected in the return dialog; never auto-applied. */
  actionIds: string[];
  createdAt: string;
  updatedAt: string;
  returnedAt: string | null;
}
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
  breakout: PlanningBreakout | null;
  /** Breakouts opened from this PM thread, so its links survive a reload. */
  breakouts: PlanningBreakout[];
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

/** One change the discussion made to a draft, with the reason it was made. */
export interface RefinementDraftRevision {
  kind: "revised" | "split" | "merged" | "dropped";
  reason: string;
  /** Draft fields that changed (revised), or an empty list for lineage entries. */
  fields: string[];
  /** The other drafts this one was split from/into or merged with. */
  relatedActionIds: string[];
  createdAt: string;
}

/** A proposal pointer; the full action stays in the planning_actions ledger. */
export interface NoteRefinementProposal {
  actionId: string;
  intent: "create" | "update";
  title: string;
  status: PlanningAction["status"];
  taskId: string | null;
  /** What the discussion changed in this draft and why, oldest first. */
  revisions: RefinementDraftRevision[];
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
