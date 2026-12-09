import { z } from "zod";

/**
 * Initiatives: the PM's living account of one outcome above its tickets.
 *
 * An initiative composes what already exists (tickets, follow-ups, checks,
 * metrics being watched, feature flags and cleanup items) and walks four
 * phases. A phase or an item is only checked off with linked evidence the
 * control plane can verify itself (a completed run, a merged PR, passing CI,
 * a worker's completed report, a Done ticket) or, for a person, their own
 * attributed confirmation. Ticket status stays the delivery truth for a
 * ticket: an initiative reads it and never writes it.
 *
 * The same operation schema is the PM's `autopilot planning initiative` tool
 * and the user's `initiative.edit` command, so one set of rules decides both.
 */

export const INITIATIVE_PHASES = ["implementation", "verification", "observation", "cleanup"] as const;
export type InitiativePhase = (typeof INITIATIVE_PHASES)[number];

/** `ticket` and `follow_up` link a planning ticket; their state is that ticket's status. */
export const INITIATIVE_ITEM_KINDS = ["ticket", "follow_up", "check", "watch", "flag", "cleanup"] as const;
export type InitiativeItemKind = (typeof INITIATIVE_ITEM_KINDS)[number];

/** The states an item can be set to directly. `done` is only reached through `complete`, with evidence. */
export const INITIATIVE_SETTABLE_STATES = ["open", "watching", "active"] as const;
/** `done` and `cancelled` are read from a linked ticket's status, never set: a cancelled ticket is closed without delivery. */
export type InitiativeItemState = (typeof INITIATIVE_SETTABLE_STATES)[number] | "done" | "cancelled";

/** `user` is a person's own attributed confirmation; the PM cannot use it. */
export const INITIATIVE_EVIDENCE_KINDS = ["run", "pr", "check", "brief", "ticket", "user"] as const;
export type InitiativeEvidenceKind = (typeof INITIATIVE_EVIDENCE_KINDS)[number];

export const INITIATIVE_LIMITS = { title: 160, summary: 300, owner: 80, items: 40, evidence: 10, note: 300, reason: 500 } as const;

const title = z.string().trim().min(1).max(INITIATIVE_LIMITS.title);
const owner = z.string().trim().max(INITIATIVE_LIMITS.owner);
const ref = z.string().trim().min(1).max(120);

const evidenceSchema = z.object({
  kind: z.enum(INITIATIVE_EVIDENCE_KINDS),
  /** The run, workstream (pr, check, brief) or ticket id. For `user`, what was confirmed. */
  ref,
  /** What the evidence shows, in a few words ("retry checks passed"). */
  note: z.string().trim().max(INITIATIVE_LIMITS.note).default(""),
});
export type InitiativeEvidenceInput = z.infer<typeof evidenceSchema>;

const itemSchema = z.object({
  kind: z.enum(INITIATIVE_ITEM_KINDS),
  /** Required unless `taskId` names the ticket, whose title is used. */
  title: z.string().trim().max(INITIATIVE_LIMITS.title).optional(),
  owner: owner.optional(),
  /** The planning ticket a `ticket` or `follow_up` item is. */
  taskId: ref.optional(),
  state: z.enum(INITIATIVE_SETTABLE_STATES).optional(),
});
export type InitiativeItemInput = z.infer<typeof itemSchema>;

const target = {
  initiativeId: ref,
  /** Exactly one of `itemId` and `phase`. */
  itemId: ref.optional(),
  phase: z.enum(INITIATIVE_PHASES).optional(),
};

export const InitiativeOperationSchema = z.discriminatedUnion("operation", [
  z.object({
    operation: z.literal("create"),
    /** Retrying the same create returns the initiative already made. */
    requestKey: z.string().trim().min(1).max(160).optional(),
    title,
    summary: z.string().trim().max(INITIATIVE_LIMITS.summary).default(""),
    owner: owner.default(""),
    items: z.array(itemSchema).max(INITIATIVE_LIMITS.items).default([]),
  }),
  z.object({
    operation: z.literal("update"),
    initiativeId: ref,
    title: title.optional(),
    summary: z.string().trim().max(INITIATIVE_LIMITS.summary).optional(),
    owner: owner.optional(),
  }),
  z.object({ operation: z.literal("add_item"), initiativeId: ref, item: itemSchema }),
  z.object({
    operation: z.literal("update_item"),
    initiativeId: ref,
    itemId: ref,
    title: title.optional(),
    owner: owner.optional(),
    state: z.enum(INITIATIVE_SETTABLE_STATES).optional(),
  }),
  z.object({
    operation: z.literal("remove_item"),
    initiativeId: ref,
    itemId: ref,
    reason: z.string().trim().min(1, "Say why the item is removed").max(INITIATIVE_LIMITS.reason),
  }),
  z.object({
    operation: z.literal("complete"),
    ...target,
    evidence: z
      .array(evidenceSchema)
      .min(1, "Completing needs linked evidence: a run, PR, check, brief or ticket that shows it")
      .max(INITIATIVE_LIMITS.evidence),
  }),
  z.object({
    operation: z.literal("reopen"),
    ...target,
    reason: z.string().trim().min(1, "Say why it is reopened").max(INITIATIVE_LIMITS.reason),
  }),
  z.object({
    operation: z.literal("sign_off"),
    initiativeId: ref,
    note: z.string().trim().max(INITIATIVE_LIMITS.note).default(""),
  }),
]);
export type InitiativeOperation = z.infer<typeof InitiativeOperationSchema>;

/** The one status an initiative reads as at a glance, from its first open phase. */
export const INITIATIVE_STATUSES = ["in_progress", "needs_check", "watching", "needs_cleanup", "ready", "signed_off"] as const;
export type InitiativeStatus = (typeof INITIATIVE_STATUSES)[number];

/** Colour family a client draws a state in: `attention` waits on someone, `good` is settled. */
export type InitiativeTone = "info" | "attention" | "good";

// The initiatives of `GET /api/projects/:id/planning`, as the Rust server
// builds them (`apps/server/src/domain/initiatives.rs`).

/** Evidence as it was verified and stored. */
export interface InitiativeEvidence {
  kind: InitiativeEvidenceKind;
  ref: string;
  /** What a reader sees: the source and, after a dot, what it shows. */
  label: string;
  note: string;
  url: string | null;
  verifiedAt: string;
  verifiedBy: string;
}

export interface InitiativeItemView {
  id: string;
  kind: InitiativeItemKind;
  kindLabel: string;
  phase: InitiativePhase;
  title: string;
  owner: string;
  taskId: string | null;
  state: InitiativeItemState;
  /** For a linked ticket, its board status ("In review"); else the state. */
  stateLabel: string;
  tone: InitiativeTone;
  evidence: InitiativeEvidence[];
}

export interface InitiativePhaseView {
  phase: InitiativePhase;
  label: string;
  required: boolean;
  /** Completed with evidence, and none of its items has opened since. */
  done: boolean;
  evidence: InitiativeEvidence[];
  completedAt: string | null;
  completedBy: string | null;
  /** The items still keeping this phase open. */
  openItems: string[];
}

export interface InitiativeEventView {
  id: string;
  actorKind: "pm" | "user";
  actorName: string;
  operation: string;
  summary: string;
  evidence: InitiativeEvidence[];
  at: string;
}

export interface InitiativeView {
  id: string;
  title: string;
  summary: string;
  owner: string;
  status: InitiativeStatus;
  statusLabel: string;
  tone: InitiativeTone;
  /** One line on what is still open, for the row under the title. */
  headline: string;
  openItems: number;
  phases: InitiativePhaseView[];
  items: InitiativeItemView[];
  signedOff: { by: string; at: string; note: string } | null;
  /** Every piece of evidence the completed phases and items rest on. */
  proof: InitiativeEvidence[];
  /** The newest change, preferring one that linked evidence. */
  latest: InitiativeEventView | null;
  events: InitiativeEventView[];
  revision: number;
  updatedAt: string;
}
