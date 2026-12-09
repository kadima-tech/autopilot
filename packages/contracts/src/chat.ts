import { z } from "zod";
import type { AttachmentRef,LineRange,ToolEdit } from "./index";
import { ChatDeliveryMode } from "./index";
import type { NoteRefinementSession,PlanningAction,PlanningBreakout } from "./planning";
import type { PromptPartId } from "./prompt-parts";
import type { ConfigurationRequestView } from "./configuration";

/*
 * The unified chat model (docs/architecture/04-chat-module.md).
 *
 * Every chat surface — a workstream, a PM conversation, a breakout, a design
 * review — is described by a ChatSpec and rendered from ChatEntry rows. The
 * projectors below turn stored rows into entries; they are pure and
 * deterministic so the API, the web app and native clients agree on the
 * transcript.
 */

export const ChatSurface = z.enum(["workstream", "planning", "breakout", "design", "supervisor", "canvas"]);
export type ChatSurface = z.infer<typeof ChatSurface>;

export const ChatRef = z.object({ surface: ChatSurface, id: z.string().min(1) });
export type ChatRef = z.infer<typeof ChatRef>;

export type ToolGrantId =
  | "pr.open"
  | "image.add"
  | "planning.context"
  | "planning.focus"
  | "planning.action"
  | "planning.plan"
  | "planning.refine"
  | "planning.note"
  | "planning.config"
  | "planning.memory"
  | "planning.initiative"
  | "planning.ask"
  | "memory.propose";

export type { PromptPartId };

export type WidgetKind =
  | "approval"
  | "run.status"
  | "run.progress"
  | "tool.call"
  | "diff"
  | "file.changed"
  | "git.commit"
  | "test.result"
  | "image"
  | "change"
  | "planning.action"
  | "planning.memory"
  | "planning.refinement"
  | "planning.breakout"
  | "planning.focus"
  | "config.request"
  | "pm.report"
  | "agent.thread"
  | "design.brief"
  | "design.stage"
  | "design.question"
  | "design.gate"
  | "design.options"
  | "error";

/**
 * How a surface picks its harness. The fallback order itself is one global,
 * settings-configured order shared by every chat.
 */
export interface HarnessPolicySpec {
  allowOpenShell: boolean;
  allowPerTurnOverride: boolean;
  /** Design filters candidates by mode/skill-pack support before the global order applies. */
  qualify?: "design-mode";
  /** A follow-up keeps the previous turn's harness only while the project policy still allows it. */
  inheritFromPreviousTurn: boolean;
}

/** Enter sends, Shift+Enter inserts a newline and Cmd/Ctrl+Enter sends now (interrupting) on every surface. */
export interface ComposerSpec {
  attachments: boolean;
  queueWhileRunning: boolean;
  interrupt: boolean;
  stop: boolean;
  harnessPicker: boolean;
  placeholder: Record<"idle" | "running" | "locked", string>;
}

export interface ChatSpec {
  surface: ChatSurface;
  harness: HarnessPolicySpec;
  tools: ToolGrantId[];
  prompt: PromptPartId[];
  widgets: WidgetKind[];
  composer: ComposerSpec;
  workspace: "git-worktree" | "scratch";
  session: "harness-resume" | "transcript-replay" | "none";
  output?: { kind: "json-file"; file: string; maxBytes: number };
  activity: "full" | "intent-only" | "progress-only";
}

export interface ChatTurnState {
  id: string;
  status: "queued" | "running" | "completed" | "failed" | "cancelled" | "pending_approval";
  adapter: string;
  model: string;
  /** The imported account the turn runs under; null for the ambient config. */
  profileId?: string | null;
  error: string | null;
  /** Why a queued turn has not started, in a sentence, when the control plane knows. */
  waiting?: string | null;
}

export interface ChatActivity {
  /** What the collapsed row shows: the latest action while live, the summary once finished. */
  label: string;
  /** Actions in the burst; a streamed reasoning chain counts once. */
  events: number;
  latest: string;
  summary: string;
  live: boolean;
  /**
   * The burst's duration. While `live`, clients tick it from the entry's
   * `createdAt` (its first action); once finished it is the stored span from
   * that action to the event that ended the burst (a message, run status or
   * the last action).
   */
  duration: string;
  /** One entry per folded event, for the expanded view. */
  entries: ChatEntry[];
}

export interface ChatEntry {
  key: string;
  seq: number | null;
  turnId: string | null;
  createdAt: string;
  role: "user" | "agent" | "system";
  kind: "text" | "thinking" | "activity" | "widget";
  /** The stored event type this entry came from, when it came from one. */
  eventType?: string;
  text?: string;
  attachments?: AttachmentRef[];
  activity?: ChatActivity;
  widget?: { type: WidgetKind; data: unknown };
  /** A user message that waited behind a running turn: how and when it was sent. */
  delivery?: ChatDelivery;
  /**
   * The agent that wrote a user-role message (the Head of Product or a PM
   * instructing another agent), by name. Absent on the user's own messages.
   */
  author?: string;
}

/** A tool call as its `tool.call` entry carries it: the call's events folded by `callId`. */
export interface ToolCallView {
  name: string;
  ok: boolean;
  callId?: string;
  /** `started` until the call's result arrives. */
  status: "started" | "completed";
  durationMs?: number;
  exitCode?: number;
  /**
   * `recorded`: `output` is what the call printed, even when empty.
   * `missing`: the harness reported no result. `withheld`: the surface shows
   * intent only, so the fields below are absent.
   */
  content: "recorded" | "missing" | "withheld";
  /** What the call is for, in one line: its description, command, file or pattern. */
  intent?: string;
  args?: Record<string, unknown>;
  command?: string;
  output?: string;
  range?: LineRange;
  edit?: ToolEdit;
}

/* ------------------------------------------------------------------ */
/* Pending messages: queue and steer                                   */
/* ------------------------------------------------------------------ */

/** Recorded on a delivered `user.message` that waited as a pending message. */
export interface ChatDelivery {
  mode: ChatDeliveryMode;
  /** When the user sent it; the event's own time is when it was delivered. */
  sentAt: string;
}

/**
 * A message accepted by the chat but not yet delivered to the agent.
 * `failed` keeps the message with the reason it could not be delivered.
 */
export interface ChatPendingMessage {
  id: string;
  text: string;
  /** Images carried with this message while it waits. */
  attachments: AttachmentRef[];
  mode: ChatDeliveryMode;
  status: "pending" | "delivering" | "failed";
  error: string | null;
  sentAt: string;
  updatedAt: string;
}

/**
 * The harness a user explicitly chose for a chat (`chat.harness.select`). It
 * holds until they choose again, on every client, and a turn sent without a
 * harness runs on it; if it cannot run the send is refused, never rerouted.
 */
export interface ChatHarnessChoice {
  adapter: string;
  /** The imported account; `null` is the project's account for the harness. */
  profileId: string | null;
  /** `null` leaves the model to the project's saved one or the harness default. */
  model: string | null;
}

export interface ChatView {
  ref: ChatRef;
  spec: ChatSpec;
  turn: ChatTurnState | null;
  entries: ChatEntry[];
  hasOlder: boolean;
  /** Messages accepted but not yet delivered, in delivery order. */
  pending: ChatPendingMessage[];
  /** The explicit harness choice; `null` is the surface's default routing. */
  harness: ChatHarnessChoice | null;
  /**
   * A workstream chat: the workstream's `version` read before the page, so the
   * transcript holds at least that state. Absent on other surfaces.
   */
  version?: number;
}

/* ------------------------------------------------------------------ */
/* Projection core                                                     */
/* ------------------------------------------------------------------ */

/** A stored chat event row, as every surface records it. */
export interface ChatEventRow {
  seq: number;
  type: string;
  payload: Record<string, unknown>;
  createdAt: string;
  turnId: string | null;
}

/** A row of the chat store (`events` with its chat columns), as the API and stream send it. */
export interface ChatStoredEvent extends ChatEventRow {
  surface: ChatSurface;
  chatId: string;
  actorId: string;
}

/**
 * The surface-specific part of a projection. Everything else — ordering,
 * folding activity bursts, interleaving entries that are not events — is
 * shared by every surface.
 */
export interface ChatProjectionStrategy<State> {
  /** Rows the transcript shows; the rest stay in the store for other views. */
  visible?(row: ChatEventRow): boolean;
  /** Event types folded into one rolling activity line. */
  activityTypes?: ReadonlySet<string>;
  prepare(rows: ChatEventRow[]): State;
  entries(row: ChatEventRow, state: State): ChatEntry[];
  /** Entries without an event of their own, placed by `createdAt` before the first later event. */
  anchored?(state: State): ChatEntry[];
  /** Entries that always follow the transcript. */
  trailing?(state: State): ChatEntry[];
}

export interface ChatProjectionOptions {
  /** The surface's turn is still running, so its trailing activity burst is live. */
  live?: boolean;
}

function base(row: ChatEventRow, role: ChatEntry["role"], kind: ChatEntry["kind"], key = `event-${row.seq}`): ChatEntry {
  return { key, seq: row.seq, turnId: row.turnId, createdAt: row.createdAt, role, kind, eventType: row.type };
}

interface WorkstreamState {
  firstTaskSeq: number | null;
  answeredTurns: Set<string>;
  /** A finished step's note on its missing turns (`stepTurnsNote`). */
  stepNote: ChatEntry | null;
}

export interface PlanningProjectionContext {
  actions: PlanningAction[];
  refinements: NoteRefinementSession[];
  /** Set when this conversation is itself a breakout. */
  breakout: PlanningBreakout | null;
  /** Breakouts known for the project, beyond the ones this detail carries. */
  breakouts: PlanningBreakout[];
  /**
   * The newest page of the transcript. Refinement sessions without an event
   * and pending proposals without one only belong there.
   */
  latestPage: boolean;
}

interface PlanningState {
  context: PlanningProjectionContext;
  started: Set<string>;
  proposed: Set<string>;
  superseded: Set<number>;
  /** The latest known state of each configuration request, by id. */
  configurations: Map<string, ConfigurationRequestView>;
}
