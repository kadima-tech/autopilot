import { z } from "zod";
import type { AttachmentRef, LineRange, StoredEvent, ToolEdit } from "./index";
import { ChatDeliveryMode, parseImageOutput } from "./index";
import type { NoteRefinementSession, PlanningAction, PlanningBreakout, PlanningDetail, PlanningEvent } from "./planning";
import type { DesignConversationEntry, DesignReviewView, DesignVersionView, DesignVisualOption } from "./design-review";
import { DESIGN_GATES, DESIGN_STAGE_LABELS } from "./design-review";
import type { PromptPartId } from "./prompt-parts";
import type { ConfigurationRequestView } from "./configuration";
import { PM_REPORT_EVENT } from "./pm-reports";
import { AGENT_THREAD_EVENT, agentAuthor } from "./agent-threads";
import { investigationWatchLabel, investigationWatchStoppedLabel } from "./investigate";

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

/** The delivery a stored `user.message` payload records, if it waited. */
export function chatDelivery(payload: Record<string, unknown> | null | undefined): ChatDelivery | null {
  const raw = payload?.delivery as { mode?: unknown; sentAt?: unknown } | undefined;
  const mode = ChatDeliveryMode.safeParse(raw?.mode);
  if (!mode.success || typeof raw?.sentAt !== "string") return null;
  return { mode: mode.data, sentAt: raw.sentAt };
}

/**
 * What the agent is told about a message that waited, beside its text, so it
 * answers a queued message as a follow-up and treats a steer as a change of
 * course rather than silently absorbing it.
 */
export function deliveryNote(delivery: ChatDelivery | null): string | undefined {
  if (!delivery) return undefined;
  return delivery.mode === "steer"
    ? "The user interrupted your previous turn with this message to change course. Your previous turn was stopped, possibly mid-reply. Acknowledge the change of direction and follow this instruction instead of finishing the interrupted work."
    : "The user sent this while you were still working on the previous turn; it was queued until that turn finished. Answer it as a follow-up.";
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

/**
 * Worker events every chat records as its agent stream. Planning and design
 * turns store these as they arrive; other worker event types stay
 * workstream-only.
 */
export const CHAT_AGENT_STREAM_TYPES: ReadonlySet<string> = new Set([
  "agent.message",
  "agent.thinking",
  "tool.call",
  "run.progress",
]);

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

export function chatEntriesFromEvents<State>(
  strategy: ChatProjectionStrategy<State>,
  events: ChatEventRow[],
  options: ChatProjectionOptions = {},
): ChatEntry[] {
  const rows = foldStreamedMessages(foldToolCalls([...events].filter((row) => strategy.visible?.(row) ?? true).sort((a, b) => a.seq - b.seq)));
  const state = strategy.prepare(rows);
  const anchored = [...(strategy.anchored?.(state) ?? [])].sort(
    (a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt) || a.key.localeCompare(b.key),
  );
  const entries: ChatEntry[] = [];
  let burst: ChatEventRow[] | null = null;
  /** The last row inside the open burst that projected to nothing. */
  let silent: ChatEventRow | undefined;
  let cursor = 0;

  const closeBurst = (live: boolean, endedBy?: ChatEventRow) => {
    if (burst) {
      const end = endedBy && endsBurst(burst[0]!, endedBy) ? endedBy : silent;
      entries.push(activityEntry(burst, live, end, (row) => strategy.entries(row, state)));
    }
    burst = null;
    silent = undefined;
  };

  for (const row of rows) {
    const at = Date.parse(row.createdAt);
    while (cursor < anchored.length && Date.parse(anchored[cursor]!.createdAt) <= at) {
      closeBurst(false);
      entries.push(anchored[cursor++]!);
    }
    if (strategy.activityTypes?.has(row.type)) {
      (burst ??= []).push(row);
      continue;
    }
    const projected = strategy.entries(row, state);
    // A row the transcript does not show (a superseded draft, a status row) must not split the burst around it.
    if (burst && projected.length === 0) {
      silent = row;
      continue;
    }
    closeBurst(false, row);
    entries.push(...projected);
  }
  if (cursor < anchored.length) {
    closeBurst(false);
    entries.push(...anchored.slice(cursor));
  }
  // Only the trailing burst is still happening; earlier ones were ended by a
  // message or lifecycle event.
  closeBurst(Boolean(options.live));
  entries.push(...(strategy.trailing?.(state) ?? []));
  return entries;
}

/**
 * One row per tool call: a later `tool.call` with the same turn and `callId`
 * folds into the first, which keeps its place in the transcript.
 */
function foldToolCalls(rows: ChatEventRow[]): ChatEventRow[] {
  const calls = new Map<string, number>();
  const folded: ChatEventRow[] = [];
  for (const row of rows) {
    const callId = row.type === "tool.call" ? row.payload.callId : undefined;
    if (typeof callId !== "string" || !callId) {
      folded.push(row);
      continue;
    }
    const key = `${row.turnId ?? ""}:${callId}`;
    const index = calls.get(key);
    if (index === undefined) {
      calls.set(key, folded.length);
      folded.push(row);
      continue;
    }
    const first = folded[index]!;
    const payload: Record<string, unknown> = { ...first.payload, ...row.payload };
    if (!hasKeys(row.payload.args)) payload.args = first.payload.args;
    if (payload.durationMs === undefined) {
      const elapsed = Date.parse(row.createdAt) - Date.parse(first.createdAt);
      if (Number.isFinite(elapsed) && elapsed >= 0) payload.durationMs = elapsed;
    }
    folded[index] = { ...first, payload };
  }
  return folded;
}

/**
 * Whether an `agent.message` whose text is `nextText` continues `previous`,
 * the turn's newest `agent.message` payload: it is still streaming
 * (`partial: true`, which only a streaming harness such as Grok sets) and the
 * new text extends what it said so far. The control plane then rewrites that
 * row instead of storing another, and a transcript shows one.
 */
export function continuesStreamedMessage(previous: Record<string, unknown>, nextText: string): boolean {
  if (previous.partial !== true) return false;
  const said = previous.text;
  return typeof said === "string" && said !== "" && nextText.startsWith(said);
}

/**
 * One row per streamed message: an `agent.message` that continues the turn's
 * open (partial) one replaces its payload and keeps its place, seq and key,
 * so rows stored apart still read as the one message that grew.
 */
function foldStreamedMessages(rows: ChatEventRow[]): ChatEventRow[] {
  const open = new Map<string, number>();
  const folded: ChatEventRow[] = [];
  for (const row of rows) {
    if (row.type !== "agent.message") {
      folded.push(row);
      continue;
    }
    const turn = row.turnId ?? "";
    const index = open.get(turn);
    const text = typeof row.payload.text === "string" ? row.payload.text : "";
    if (index !== undefined && continuesStreamedMessage(folded[index]!.payload, text)) {
      folded[index] = { ...folded[index]!, payload: row.payload };
      continue;
    }
    open.set(turn, folded.length);
    folded.push(row);
  }
  return folded;
}

function hasKeys(value: unknown): boolean {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value) && Object.keys(value as object).length > 0;
}

const INTENT_MAX = 120;

function firstLine(text: string): string {
  const line = text.split("\n").find((part) => part.trim())?.trim() ?? "";
  return line.length > INTENT_MAX ? `${line.slice(0, INTENT_MAX - 1)}…` : line;
}

function toolCommand(args: Record<string, unknown>): string | undefined {
  const command = args.command ?? args.cmd;
  if (typeof command === "string") return command || undefined;
  if (Array.isArray(command)) return command.map((part) => str(part)).join(" ") || undefined;
  return undefined;
}

const INTENT_PATH_KEYS = ["file_path", "filePath", "path", "notebook_path"];
const INTENT_TEXT_KEYS = ["pattern", "query", "url", "prompt"];

function toolIntent(args: Record<string, unknown>): string | undefined {
  const text = (keys: string[]) => keys.map((key) => args[key]).find((value) => typeof value === "string" && value.trim()) as string | undefined;
  const description = text(["description"]);
  if (description) return firstLine(description);
  const command = toolCommand(args);
  if (command) return firstLine(command);
  const file = text(INTENT_PATH_KEYS);
  if (file) return file.split(/[\\/]/).pop() || file;
  const other = text(INTENT_TEXT_KEYS);
  return other ? firstLine(other) : undefined;
}

/**
 * The one place a `tool.call` payload becomes what a chat shows. `intent`
 * surfaces (PM, breakout, Head of Product) get the tool's name, duration and
 * outcome only: never its arguments, command, output, read range or diff.
 */
export function toolCallView(payload: Record<string, unknown>, show: "full" | "intent"): ToolCallView {
  const number = (value: unknown) => (typeof value === "number" && Number.isFinite(value) ? value : undefined);
  const view: ToolCallView = {
    name: str(payload.name ?? "tool"),
    ok: payload.ok !== false,
    status: payload.phase === "started" ? "started" : "completed",
    content: "withheld",
  };
  if (typeof payload.callId === "string" && payload.callId) view.callId = payload.callId;
  const durationMs = number(payload.durationMs);
  if (durationMs !== undefined) view.durationMs = durationMs;
  const exitCode = number(payload.exitCode);
  if (exitCode !== undefined) view.exitCode = exitCode;
  if (show === "intent") return view;

  const args = hasKeys(payload.args) ? (payload.args as Record<string, unknown>) : {};
  const output = str(payload.output);
  const edit = payload.edit && typeof payload.edit === "object" ? (payload.edit as ToolEdit) : undefined;
  view.content = payload.phase === "completed" || output !== "" || edit ? "recorded" : "missing";
  const intent = toolIntent(args);
  if (intent) view.intent = intent;
  view.args = args;
  const command = toolCommand(args);
  if (command) view.command = command;
  view.output = output;
  if (payload.range && typeof payload.range === "object") view.range = payload.range as LineRange;
  if (edit) view.edit = edit;
  return view;
}

/** An event in the burst's own turn ends it; an unrelated later row does not. */
function endsBurst(first: ChatEventRow, row: ChatEventRow): boolean {
  return first.turnId !== null && row.turnId === first.turnId;
}

/**
 * The burst's end: the event that ended it, but never before the last action
 * it folded. A late row with an older timestamp cannot shorten the duration.
 */
function burstEnd(first: ChatEventRow, last: ChatEventRow, endedBy?: ChatEventRow): string {
  if (!endedBy || !endsBurst(first, endedBy)) return last.createdAt;
  const lastMs = Date.parse(last.createdAt);
  const endMs = Date.parse(endedBy.createdAt);
  return Number.isFinite(lastMs) && Number.isFinite(endMs) && endMs > lastMs
    ? endedBy.createdAt
    : last.createdAt;
}

function activityEntry(
  rows: ChatEventRow[],
  live: boolean,
  endedBy: ChatEventRow | undefined,
  project: (row: ChatEventRow) => ChatEntry[],
): ChatEntry {
  const first = rows[0]!;
  const last = rows[rows.length - 1]!;
  const latest = latestActivity(last);
  const summary = summarizeActivity(rows);
  return {
    // Pinned to the first event so an expanded burst stays expanded as it grows.
    key: `activity:${first.turnId ?? "none"}:${first.seq}`,
    seq: first.seq,
    turnId: first.turnId,
    createdAt: first.createdAt,
    role: "agent",
    kind: "activity",
    activity: {
      label: live ? latest : summary,
      events: activityCount(rows),
      latest,
      summary,
      live,
      duration: formatDuration(first.createdAt, burstEnd(first, last, endedBy)),
      entries: rows.flatMap(project),
    },
  };
}

function str(value: unknown, fallback = ""): string {
  return value === undefined || value === null ? fallback : String(value);
}

function countLabel(count: number): string {
  return `${count} action${count === 1 ? "" : "s"}`;
}

/** A streamed reasoning chain is one thing the model did, so it counts once. */
function activityCount(rows: ChatEventRow[]): number {
  let count = 0;
  let thinking = false;
  for (const row of rows) {
    if (row.type === "agent.thinking") thinking = true;
    else count += 1;
  }
  return count + (thinking ? 1 : 0);
}

function summarizeActivity(rows: ChatEventRow[]): string {
  // A file reported when written and again when committed counts once.
  const files = new Set<string>();
  let commits = 0;
  let tests = 0;
  let failedTests = 0;
  for (const row of rows) {
    const payload = row.payload;
    if (row.type === "file.changed") {
      const file = str(payload.path).trim();
      if (file) files.add(file);
    } else if (row.type === "git.commit") commits += 1;
    else if (row.type === "test.result") {
      tests += 1;
      if (payload.status === "failed") failedTests += 1;
    }
  }
  const parts = [countLabel(activityCount(rows))];
  if (files.size > 0) parts.push(`${files.size} file${files.size === 1 ? "" : "s"}`);
  if (commits > 0) parts.push(`${commits} commit${commits === 1 ? "" : "s"}`);
  if (tests > 0) {
    parts.push(
      failedTests > 0
        ? `${tests} test${tests === 1 ? "" : "s"}, ${failedTests} failed`
        : `${tests} test${tests === 1 ? "" : "s"} passed`,
    );
  }
  return parts.join(" · ");
}

function latestActivity(row: ChatEventRow): string {
  const payload = row.payload;
  switch (row.type) {
    case "tool.call": {
      const output = str(payload.output);
      const lines = output ? output.split("\n").length : 0;
      return `${payload.ok === false ? "Failed " : ""}${str(payload.name ?? "tool")}${lines ? ` · ${lines} lines` : ""}`;
    }
    case "run.progress":
    case "agent.progress":
      return str(payload.message ?? "Working");
    case "agent.thinking":
      return latestThinkingLine(str(payload.text));
    case "file.changed":
      return `${str(payload.path ?? "file")} +${str(payload.additions ?? 0)} −${str(payload.deletions ?? 0)}`;
    case "git.commit":
      return `Committed ${str(payload.sha).slice(0, 7)} · ${str(payload.subject)}`;
    case "test.result":
      return `${str(payload.name ?? "tests")} ${str(payload.status)}`;
    default:
      return row.type;
  }
}

/** The one line a collapsed reasoning block shows: its latest line, without Markdown decoration. */
export function latestThinkingLine(text: string): string {
  const lines = str(text)
    .replace(/\r\n?/g, "\n")
    .replace(/\u001b\[[0-?]*[ -/]*[@-~]/g, "")
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  return (lines[lines.length - 1] ?? "")
    .replace(/^#{1,6}\s+/, "")
    .replace(/^>\s*/, "")
    .replace(/^([-*+]|\d+[.)])\s+/, "")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/[*_~`]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function formatDuration(from: string, to: string): string {
  return formatSpan(new Date(from).getTime(), new Date(to).getTime());
}

/**
 * The chat's duration buckets for a span that is still running: clients call
 * this once a second with `Date.now()` while an activity burst is live.
 */
export function formatElapsed(from: string, nowMs: number): string {
  return formatSpan(new Date(from).getTime(), nowMs);
}

function formatSpan(start: number, end: number): string {
  if (!Number.isFinite(start) || !Number.isFinite(end) || end <= start) return "";
  const seconds = Math.max(1, Math.round((end - start) / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  if (minutes < 60) return rest ? `${minutes}m ${rest}s` : `${minutes}m`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

function base(row: ChatEventRow, role: ChatEntry["role"], kind: ChatEntry["kind"], key = `event-${row.seq}`): ChatEntry {
  return { key, seq: row.seq, turnId: row.turnId, createdAt: row.createdAt, role, kind, eventType: row.type };
}

function textEntry(row: ChatEventRow, role: ChatEntry["role"], text: string, attachments?: unknown): ChatEntry {
  const entry: ChatEntry = { ...base(row, role, "text"), text };
  if (Array.isArray(attachments)) entry.attachments = attachments as AttachmentRef[];
  return entry;
}

function widgetEntry(row: ChatEventRow, role: ChatEntry["role"], type: WidgetKind, data: unknown, key?: string): ChatEntry {
  return { ...base(row, role, "widget", key), widget: { type, data } };
}

/** A message sent into a chat: the user's, or another agent's under its name (agent-threads.ts). */
function messageEntry(row: ChatEventRow): ChatEntry {
  const entry = textEntry(row, "user", str(row.payload.text), row.payload.attachments);
  const author = agentAuthor(row.payload);
  return author ? { ...entry, author: author.name } : entry;
}

/**
 * One agent-to-agent exchange's line in a main conversation. The row names
 * only the thread and exchange; the API fills in the two agents, where the
 * exchange stands and the thread behind it (`AgentThreadView`).
 */
function agentThreadEntry(row: ChatEventRow): ChatEntry {
  return widgetEntry(row, "system", "agent.thread", { threadId: str(row.payload.threadId), exchangeId: str(row.payload.exchangeId) });
}

/* ------------------------------------------------------------------ */
/* Workstream                                                          */
/* ------------------------------------------------------------------ */

/**
 * Events the model emits while it works, rather than things it has to say.
 * They fold into one burst; a message, approval or lifecycle event ends it.
 */
export const WORKSTREAM_ACTIVITY_TYPES: ReadonlySet<string> = new Set([
  "run.progress",
  "agent.thinking",
  "tool.call",
  "file.changed",
  "git.commit",
  "test.result",
]);

/**
 * What an agent's turn reports that a workstream transcript shows: its
 * activity, messages and images. A workflow node's turn keeps exactly these
 * on its step workstream, so they render as an engineering run's do.
 */
export const AGENT_TURN_TYPES: ReadonlySet<string> = new Set([
  ...WORKSTREAM_ACTIVITY_TYPES,
  "agent.message",
  "agent.image",
  "agent.image.missing",
]);

/** A finished workflow step whose agent reported nothing: no agent started on it. */
export const STEP_NEVER_RAN = "This step never ran: no agent started on it.";
/** A finished workflow step whose agent ran and reported nothing. */
export const STEP_RAN_QUIETLY = "The agent ran but reported no turns.";
/** A finished workflow step from before node turns were kept on its workstream. */
export const STEP_TURNS_NOT_RECORDED = "No agent turns were recorded: this step ran before node runs kept them.";

/**
 * What a finished workflow step's transcript says when it shows no agent
 * turns, and the `step.status` row it follows: that the step never ran, ran
 * without a word, or ran before its turns were kept. Null while it is still
 * queued or running, when it shows turns, or on a workstream that is not a step.
 */
export function stepTurnsNote(rows: ChatEventRow[]): { row: ChatEventRow; note: string } | null {
  const statuses = rows.filter((row) => row.type === "step.status");
  const last = statuses.at(-1);
  if (!last) return null;
  const status = (row: ChatEventRow) => str(row.payload.status);
  if (status(last) === "queued" || status(last) === "running" || rows.some((row) => AGENT_TURN_TYPES.has(row.type))) return null;
  const note = !statuses.some((row) => status(row) === "running")
    ? STEP_NEVER_RAN
    : statuses.some((row) => row.payload.recordsTurns === true)
      ? STEP_RAN_QUIETLY
      : STEP_TURNS_NOT_RECORDED;
  return { row: last, note };
}

/** The entry for one activity event, on every surface that shows the full stream. */
function activityEntries(row: ChatEventRow): ChatEntry[] {
  const p = row.payload;
  switch (row.type) {
    case "agent.thinking":
      return [{ ...base(row, "agent", "thinking"), text: str(p.text) }];
    case "tool.call":
      return [widgetEntry(row, "agent", "tool.call", toolCallView(p, "full"))];
    case "run.progress":
      return [widgetEntry(row, "system", "run.progress", p)];
    case "file.changed":
    case "git.commit":
    case "test.result":
      return [widgetEntry(row, "agent", row.type, p)];
    default:
      return [];
  }
}

interface WorkstreamState {
  firstTaskSeq: number | null;
  answeredTurns: Set<string>;
  /** A finished step's note on its missing turns (`stepTurnsNote`). */
  stepNote: ChatEntry | null;
}

/**
 * The first task row is the objective the workstream opened with, unless a
 * user message came first (an imported transcript, or a follow-up's trigger).
 */
function firstTaskPromptSeq(rows: ChatEventRow[]): number | null {
  const task = rows.find((row) => row.type === "task.created");
  if (!task) return null;
  return rows.some((row) => row.type === "user.message" && row.seq < task.seq) ? null : task.seq;
}

/** Turns whose answer was already streamed; their completion summary would repeat it. */
function turnsWithAgentAnswer(rows: ChatEventRow[]): Set<string> {
  const answered = new Set<string>();
  for (const row of rows) {
    if (row.type !== "agent.message" || !row.turnId) continue;
    const text = row.payload.text;
    if (typeof text === "string" && text.trim()) answered.add(row.turnId);
  }
  return answered;
}

function workstreamLine(row: ChatEventRow): string {
  const p = row.payload;
  switch (row.type) {
    case "workstream.created":
      return `Workstream created on ${str(p.branch)}`;
    case "workstream.imported":
      return `Imported from ${str(p.source)} workspace ${str(p.workspaceName || p.workspaceId)} on ${str(p.branch)}${p.state ? ` · state: ${str(p.state)}` : ""}`;
    case "task.created":
      return `Task created · ${str(p.risk)} risk`;
    case "routing.decided": {
      const reasons = Array.isArray(p.reasons)
        ? p.reasons.map((reason) => str(reason)).filter(Boolean).join(" · ")
        : "";
      // Which harness ran and why the chosen one was skipped comes first: never a silent switch.
      const reason = [str(p.harnessFallback), str(p.modelReason) || reasons].filter(Boolean).join(" · ");
      const fallback = p.fallback === true ? " · fallback" : "";
      return `Routed to ${str(p.adapter)} / ${str(p.model)}${reason ? ` — ${reason}` : ""}${fallback}`;
    }
    case "run.queued":
      return `Run queued (attempt ${str(p.attempt)})`;
    case "run.leased":
      return `Leased to ${str(p.runtimeId)} · epoch ${str(p.epoch)}`;
    case "run.started":
      return "Run started";
    case "attention.resolved":
      return `Attention resolved · ${str(p.dedupeKey)}`;
    case "investigate.watch.started":
      return investigationWatchLabel(str(p.stream), str(p.computer));
    case "investigate.watch.stopped":
      return investigationWatchStoppedLabel(str(p.stream), str(p.reason));
    // Discovery's own account of itself: one text, shared with the ticket.
    case "discovery.recorded":
    case "discovery.decided":
    case "review.automated":
    case "step.status":
    case "workflow.delivered":
      return str(p.message) || row.type;
    case "workstream.integrated":
      return `Merged into ${str(p.branch)}`;
    case "workstream.archived":
      return "Archived · hidden from the lists (branch kept)";
    case "workstream.unarchived":
      return "Restored to the lists";
    case "workstream.unpushed.held":
      return p.refused && typeof p.refused === "object"
        ? `The forge refused the push; the commits are held on ${str(p.runtimeName)}`
        : `Unpushed commits are held on ${str(p.runtimeName)}`;
    case "workstream.unpushed.cleared":
      return p.reason === "discarded" ? `Unpushed commits on ${str(p.runtimeName)} were discarded` : "Unpushed commits were pushed";
    case "git.pushed":
      return `Pushed ${str(p.sha).slice(0, 7)} to the forge`;
    default:
      return row.type;
  }
}

/** An approval card or its decision: an engineering run's, or a design run's tool call. */
function approvalEntries(row: ChatEventRow): ChatEntry[] {
  return [widgetEntry(row, "system", "approval", row.payload)];
}

function workstreamEntries(row: ChatEventRow, state: WorkstreamState): ChatEntry[] {
  const p = row.payload;
  switch (row.type) {
    case "user.message":
      return [messageEntry(row)];
    case AGENT_THREAD_EVENT:
      return [agentThreadEntry(row)];
    case "task.created": {
      const prompt = str(p.objective).trim() || str(p.title).trim();
      if (row.seq === state.firstTaskSeq && prompt) return [textEntry(row, "user", prompt, p.attachments)];
      return [textEntry(row, "system", workstreamLine(row))];
    }
    case "agent.message":
      return [textEntry(row, "agent", str(p.text))];
    case "agent.image":
      return [widgetEntry(row, "agent", "image", { image: parseImageOutput(p.image) })];
    case "agent.image.missing":
      return [textEntry(row, "system", `Screenshot not captured: ${str(p.reason).trim() || "no reason given"}`)];
    case "agent.thinking":
    case "tool.call":
    case "run.progress":
    case "file.changed":
    case "git.commit":
    case "test.result":
      return activityEntries(row);
    case "run.completed":
      return [widgetEntry(row, "system", "run.status", {
        status: "completed",
        hasAnswer: row.turnId ? state.answeredTurns.has(row.turnId) : false,
        payload: p,
      })];
    case "run.failed":
      return [widgetEntry(row, "system", "run.status", { status: "failed", error: str(p.error), payload: p })];
    case "run.stalled":
      return [widgetEntry(row, "system", "run.status", { status: "stalled", reason: str(p.reason), payload: p })];
    case "run.interrupted":
      return [widgetEntry(row, "system", "run.status", {
        status: "recovering",
        reason: str(p.reason),
        safePoint: str(p.safePoint),
        recoverable: p.recoverable !== false,
        payload: p,
      })];
    case "run.resumed":
      return [widgetEntry(row, "system", "run.status", {
        status: "resumed",
        reason: str(p.reason),
        safePoint: str(p.safePoint),
        payload: p,
      })];
    case "run.paused":
      return [widgetEntry(row, "system", "run.status", { status: "paused", reason: str(p.reason), payload: p })];
    case "run.continued":
      return [widgetEntry(row, "system", "run.status", { status: "continued", reason: str(p.reason), payload: p })];
    case "run.cancelled":
      return [widgetEntry(row, "system", "run.status", { status: "cancelled", reason: str(p.reason), payload: p })];
    case "approval.requested":
    case "approval.resolved":
      return approvalEntries(row);
    case "change.requested":
    case "change.opened":
    case "change.ready":
    case "change.failed":
      return [widgetEntry(row, "system", "change", p)];
    // State the header already shows, not something that happened in the conversation.
    case "change.observed":
    case "ci.observed":
    case "workstream.workspace.chosen":
    case "workstream.workspace.prepared":
    case "workstream.workspace.failed":
    case "workstream.state.baselined":
    case "run.stop.requested":
    case "run.status.baselined":
      return [];
    default:
      return [textEntry(row, "system", workstreamLine(row))];
  }
}

export const workstreamProjection: ChatProjectionStrategy<WorkstreamState> = {
  activityTypes: WORKSTREAM_ACTIVITY_TYPES,
  prepare: (rows) => {
    const step = stepTurnsNote(rows);
    const stepNote = step ? { ...base(step.row, "system", "text", `step-note-${step.row.seq}`), text: step.note } : null;
    return { firstTaskSeq: firstTaskPromptSeq(rows), answeredTurns: turnsWithAgentAnswer(rows), stepNote };
  },
  entries: workstreamEntries,
  trailing: ({ stepNote }) => (stepNote ? [stepNote] : []),
};

/** Workstream events keep their run id as the turn id. */
export function chatRowFromStoredEvent(event: StoredEvent): ChatEventRow {
  return { seq: event.seq, type: event.type, payload: event.payload, createdAt: event.createdAt, turnId: event.runId };
}

export function chatEntriesFromWorkstreamEvents(events: StoredEvent[], options: ChatProjectionOptions = {}): ChatEntry[] {
  return chatEntriesFromEvents(workstreamProjection, events.map(chatRowFromStoredEvent), options);
}

/* ------------------------------------------------------------------ */
/* Planning and breakout                                               */
/* ------------------------------------------------------------------ */

export const PLANNING_TRANSCRIPT_TYPES: ReadonlySet<string> = new Set([
  "user.message",
  "agent.message",
  "action.proposed",
  "action.result",
  "panel.focus",
  "config.requested",
  "config.updated",
  "refinement.started",
  "memory.created",
  "memory.corrected",
  "breakout.opened",
  "breakout.returned",
  "approval.requested",
  "approval.resolved",
  PM_REPORT_EVENT,
  AGENT_THREAD_EVENT,
]);

/**
 * What an intent-only surface folds into its activity burst: the control
 * plane's `agent.progress` lines and tool calls with their content withheld.
 */
export const INTENT_ACTIVITY_TYPES: ReadonlySet<string> = new Set(["agent.progress", "tool.call"]);

export function intentActivityEntries(row: ChatEventRow): ChatEntry[] {
  if (row.type === "tool.call") return [widgetEntry(row, "agent", "tool.call", toolCallView(row.payload, "intent"))];
  return [widgetEntry(row, "system", "run.progress", { message: str(row.payload.message) })];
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

/**
 * Fold `config.requested` and later `config.updated` rows into one state per
 * request. Only presence metadata is ever stored in these events.
 */
function configurationStates(rows: ChatEventRow[]): Map<string, ConfigurationRequestView> {
  const states = new Map<string, ConfigurationRequestView>();
  for (const row of rows) {
    if (row.type === "config.requested") {
      const request = (row.payload as { request?: unknown }).request;
      if (request && typeof request === "object" && !Array.isArray(request)) {
        const view = request as ConfigurationRequestView;
        states.set(view.id, { ...view });
      }
    }
  }
  for (const row of rows) {
    if (row.type !== "config.updated") continue;
    const payload = row.payload as Record<string, unknown>;
    const id = str(payload.requestId);
    const existing = states.get(id);
    if (!existing) continue;
    const status = payload.status;
    states.set(id, {
      ...existing,
      status: status === "pending" || status === "set" || status === "revoked" ? status : existing.status,
      valueScope:
        payload.scope === "project" || payload.scope === "account"
          ? payload.scope
          : null,
      setBy: payload.setBy == null ? null : str(payload.setBy),
      setAt: payload.setAt == null ? null : str(payload.setAt),
    });
  }
  return states;
}

/**
 * Every `agent.message` row but the newest of its turn. Harnesses re-emit a
 * message as it grows, and the PM transcript shows one answer per turn.
 */
export function supersededAgentMessages(rows: ChatEventRow[]): Set<number> {
  const latest = new Map<string, number>();
  for (const row of rows) {
    if (row.type !== "agent.message" || !row.turnId) continue;
    latest.set(row.turnId, Math.max(latest.get(row.turnId) ?? -Infinity, row.seq));
  }
  const superseded = new Set<number>();
  for (const row of rows) {
    if (row.type === "agent.message" && row.turnId && latest.get(row.turnId) !== row.seq) superseded.add(row.seq);
  }
  return superseded;
}

function isLiveAction(action: PlanningAction): boolean {
  return action.status === "pending" || action.status === "applying";
}

function planningEntries(row: ChatEventRow, { context, superseded, configurations }: PlanningState): ChatEntry[] {
  const p = row.payload;
  switch (row.type) {
    case "user.message": {
      const entry = messageEntry(row);
      const delivery = chatDelivery(p);
      return [delivery ? { ...entry, delivery } : entry];
    }
    case "agent.message":
      return superseded.has(row.seq) ? [] : [textEntry(row, "agent", str(p.text))];
    case "agent.progress":
    case "tool.call":
      return intentActivityEntries(row);
    case "panel.focus":
      return [widgetEntry(row, "agent", "planning.focus", { focus: p })];
    case "approval.requested":
    case "approval.resolved":
      return approvalEntries(row);
    case "config.requested": {
      const request = configurations.get(str((p as { request?: { id?: unknown } }).request?.id));
      // One card per request, kept at the point it was asked for while later
      // updates fold into it.
      return request
        ? [widgetEntry(row, "agent", "config.request", { request }, `config-${request.id}`)]
        : [];
    }
    case "config.updated":
      return [];
    case "memory.created":
    case "memory.corrected":
      return [widgetEntry(row, "system", "planning.memory", {
        kind: row.type === "memory.corrected" ? "corrected" : "created",
        memory: p.memory,
        ...(p.previousStatement === undefined ? {} : { previousStatement: p.previousStatement }),
        ...(p.reason === undefined ? {} : { reason: p.reason }),
      })];
    case "breakout.opened":
    case "breakout.returned": {
      const linked =
        context.breakouts.find((item) => item.id === p.breakoutId) ??
        (context.breakout?.id === p.breakoutId ? context.breakout : null);
      // A returned breakout is one card at its return point; inside the
      // breakout itself the banner already shows the return.
      if (row.type === "breakout.opened" && linked?.status === "returned") return [];
      if (row.type === "breakout.returned" && context.breakout) return [];
      return [widgetEntry(row, "system", "planning.breakout", { breakoutId: str(p.breakoutId), breakout: linked ?? null, payload: p })];
    }
    case PM_REPORT_EVENT:
      return [widgetEntry(row, "system", "pm.report", { report: p })];
    case AGENT_THREAD_EVENT:
      return [agentThreadEntry(row)];
    case "refinement.started": {
      const session = context.refinements.find((item) => item.id === p.sessionId);
      return session ? [widgetEntry(row, "agent", "planning.refinement", refinementData(session, context.actions, context.breakout !== null))] : [];
    }
    case "action.proposed":
      return context.actions
        .filter((action) => action.id === p.actionId && isLiveAction(action) && action.action.kind !== "refine_note")
        .map((action) => widgetEntry(row, "agent", "planning.action", { kind: "proposal", action }, `event-${row.seq}-${action.id}`));
    default: {
      // The action names what the outcome changed; the event alone only has its id.
      const action = context.actions.find((item) => item.id === p.actionId) ?? null;
      return [widgetEntry(row, "system", "planning.action", { kind: "outcome", actionId: str(p.actionId), payload: p, action })];
    }
  }
}

/** A session with the full actions behind its proposals, for their outcome and criteria. */
function refinementData(session: NoteRefinementSession, actions: PlanningAction[], workingSession: boolean) {
  const ids = new Set(session.notes.flatMap((note) => note.proposals.map((proposal) => proposal.actionId)));
  return { session, actions: actions.filter((action) => ids.has(action.id)), workingSession };
}

function refinementEntry(session: NoteRefinementSession, actions: PlanningAction[], workingSession: boolean): ChatEntry {
  return {
    key: `refinement-${session.id}`,
    seq: null,
    turnId: null,
    createdAt: session.createdAt,
    role: "agent",
    kind: "widget",
    widget: { type: "planning.refinement", data: refinementData(session, actions, workingSession) },
  };
}

export function planningProjection(context: PlanningProjectionContext): ChatProjectionStrategy<PlanningState> {
  return {
    visible: (row) => PLANNING_TRANSCRIPT_TYPES.has(row.type) || INTENT_ACTIVITY_TYPES.has(row.type),
    activityTypes: INTENT_ACTIVITY_TYPES,
    prepare: (rows) => ({
      context,
      started: new Set(rows.filter((row) => row.type === "refinement.started").map((row) => str(row.payload.sessionId))),
      proposed: new Set(rows.filter((row) => row.type === "action.proposed").map((row) => str(row.payload.actionId))),
      superseded: supersededAgentMessages(rows),
      configurations: configurationStates(rows),
    }),
    entries: planningEntries,
    anchored: ({ started }) =>
      context.latestPage
        ? [...context.refinements]
            .filter((session) => !started.has(session.id))
            .sort((a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt) || a.id.localeCompare(b.id))
            .map((session) => refinementEntry(session, context.actions, context.breakout !== null))
        : [],
    trailing: ({ proposed }) =>
      context.latestPage
        ? context.actions
            .filter((action) => action.status === "pending" && action.action.kind !== "refine_note" && !proposed.has(action.id))
            .map((action) => ({
              key: `action-${action.id}`,
              seq: null,
              turnId: null,
              createdAt: action.createdAt,
              role: "agent" as const,
              kind: "widget" as const,
              widget: { type: "planning.action" as const, data: { kind: "proposal", action } },
            }))
        : [],
  };
}

export function chatRowFromPlanningEvent(event: PlanningEvent): ChatEventRow {
  return { seq: event.seq, type: event.type, payload: event.payload, createdAt: event.createdAt, turnId: event.turnId };
}

export function chatEntriesFromPlanning(
  events: PlanningEvent[],
  detail: Pick<PlanningDetail, "actions" | "refinements" | "breakout"> & { breakouts?: PlanningBreakout[] },
  options: ChatProjectionOptions & { breakouts?: PlanningBreakout[]; latestPage?: boolean } = {},
): ChatEntry[] {
  const context: PlanningProjectionContext = {
    actions: detail.actions,
    refinements: detail.refinements ?? [],
    breakout: detail.breakout,
    breakouts: [...(options.breakouts ?? []), ...(detail.breakouts ?? [])],
    latestPage: options.latestPage ?? true,
  };
  return chatEntriesFromEvents(planningProjection(context), events.map(chatRowFromPlanningEvent), options);
}

/* ------------------------------------------------------------------ */
/* Design (legacy derived conversations)                               */
/* ------------------------------------------------------------------ */

function designStageSummary(version: DesignVersionView): string {
  if (version.stage === "brief") {
    return "I wrote the discovery brief and listed the questions I need answered before drawing designs.";
  }
  if (version.stage === "directions") {
    const items = version.artifact.options ?? version.artifact.directions ?? [];
    if (items.length > 0) return `I worked out ${items.length} designs: ${items.map((item) => item.name).join(", ")}. The canvas has the previews.`;
  }
  if (version.artifact.format === "html") {
    return `${version.artifact.title}. The interactive prototype is ready in the Spec tab of the canvas.`;
  }
  const clean = version.artifact.body.replace(/^#{1,6}\s+.*$/gm, "").replace(/^_.*_$/gm, "").trim();
  const paragraph = clean.split(/\n\s*\n/).map((part) => part.trim()).find((part) => part.length > 0);
  return paragraph ? `${version.artifact.title}. ${paragraph.slice(0, 280)}${paragraph.length > 280 ? "…" : ""}` : version.artifact.title;
}

/** The transcript a review derives when the API did not send one. */
function derivedDesignConversation(review: DesignReviewView): DesignConversationEntry[] {
  const entries: DesignConversationEntry[] = [
    { id: "brief", role: "user", kind: "brief", body: review.brief, stage: null, versionId: null, createdAt: review.createdAt },
  ];
  for (const version of [...review.versions].sort((a, b) => a.createdAt.localeCompare(b.createdAt))) {
    if (version.notes.trim()) {
      entries.push({ id: `note-${version.id}`, role: "user", kind: "message", body: version.notes, stage: version.stage, versionId: version.id, createdAt: version.createdAt });
    }
    entries.push({ id: `stage-${version.id}`, role: "agent", kind: "stage", body: designStageSummary(version), stage: version.stage, versionId: version.id, createdAt: version.createdAt });
  }
  for (const decision of review.gates) {
    entries.push({
      id: `gate-${decision.id}`,
      role: "system",
      kind: decision.gate === "g2" && decision.decision === "approved" ? "handoff" : "gate",
      body: decision.decision === "approved"
        ? `${decision.gate.toUpperCase()} approved${decision.directionId ? ` — ${decision.directionId}` : ""}.${decision.note ? ` ${decision.note}` : ""}`
        : `${decision.gate.toUpperCase()} rejected.${decision.note ? ` ${decision.note}` : ""}`,
      stage: DESIGN_GATES.find((gate) => gate.id === decision.gate)?.stage ?? null,
      versionId: decision.versionId,
      createdAt: decision.createdAt,
    });
  }
  return entries.sort((a, b) => a.createdAt.localeCompare(b.createdAt));
}

function designOptions(version: DesignVersionView): DesignVisualOption[] {
  if (version.artifact.options?.length) return version.artifact.options;
  return (version.artifact.directions ?? []).map((direction) => ({
    id: direction.id,
    name: direction.name,
    summary: direction.summary,
    body: [`## ${direction.name}`, "", direction.summary, "", ...direction.tradeoffs.map((tradeoff) => `- ${tradeoff}`), "", `**Best for:** ${direction.bestFor}`].join("\n"),
  }));
}

function designBody(entry: DesignConversationEntry): string {
  // Older rows were projected from HTML artifact bodies before they were summarised.
  if (entry.role === "agent" && entry.stage === "spec" && /<!doctype\s+html/i.test(entry.body)) {
    return `${DESIGN_STAGE_LABELS[entry.stage]} output. The interactive prototype is ready in the Spec tab of the canvas.`;
  }
  return entry.body;
}

function designStreamEntries(row: ChatEventRow): ChatEntry[] {
  const p = row.payload;
  switch (row.type) {
    case "user.message":
      return [textEntry(row, "user", str(p.text), p.attachments)];
    case "agent.message":
      return [textEntry(row, "agent", str(p.text))];
    case "approval.requested":
    case "approval.resolved":
      return approvalEntries(row);
    default:
      return activityEntries(row);
  }
}

/**
 * A design review whose turns recorded their agent stream. The review record
 * still owns the brief, stage outputs and gates, so those are placed among the
 * stream rows by time.
 */
export function chatEntriesFromDesignEvents(
  review: DesignReviewView,
  rows: ChatEventRow[],
  options: ChatProjectionOptions & { latestPage?: boolean; storedUserTurns?: ReadonlySet<string> } = {},
): ChatEntry[] {
  // Record entries belong to the newest page only, or every older page would repeat them.
  // A user message the store already holds is omitted from the derived record:
  // its event is the single transcript row, at the time it was sent.
  const record = options.latestPage === false
    ? []
    : chatEntriesFromDesign(review).filter(
        (entry) => entry.role !== "user" || !entry.turnId || !options.storedUserTurns?.has(entry.turnId),
      );
  if (rows.length === 0) return record;
  const stream = chatEntriesFromEvents(
    { activityTypes: WORKSTREAM_ACTIVITY_TYPES, prepare: () => null, entries: designStreamEntries },
    rows,
    options,
  );
  // Not `anchored`: that re-sorts by key on equal times and would put a
  // stage's options card above the stage itself.
  const merged: ChatEntry[] = [];
  let next = 0;
  for (const entry of stream) {
    while (next < record.length && Date.parse(record[next]!.createdAt) <= Date.parse(entry.createdAt)) merged.push(record[next++]!);
    merged.push(entry);
  }
  return merged.concat(record.slice(next));
}

/**
 * Entries for a design review whose conversation is derived from the review
 * record. Reviews that record their agent stream as chat events use
 * `chatEntriesFromEvents` instead.
 */
export function chatEntriesFromDesign(review: DesignReviewView): ChatEntry[] {
  const conversation = review.conversation?.length ? review.conversation : derivedDesignConversation(review);
  const entries: ChatEntry[] = [];
  for (const item of conversation) {
    const entry: ChatEntry = { key: item.id, seq: null, turnId: item.turnId ?? null, createdAt: item.createdAt, role: item.role, kind: "widget" };
    const meta = { stage: item.stage, versionId: item.versionId };
    switch (item.kind) {
      case "brief":
        entries.push({ ...entry, widget: { type: "design.brief", data: { ...meta, body: item.body } } });
        break;
      case "message":
        entries.push({ ...entry, kind: "text", text: item.body });
        break;
      case "stage": {
        entries.push({ ...entry, widget: { type: "design.stage", data: { ...meta, body: designBody(item) } } });
        const version = item.stage === "directions" ? review.versions.find((candidate) => candidate.id === item.versionId) : undefined;
        const options = version ? designOptions(version) : [];
        if (options.length) {
          entries.push({ ...entry, key: `options-${item.versionId}`, widget: { type: "design.options", data: { ...meta, options } } });
        }
        break;
      }
      case "question":
        entries.push({
          ...entry,
          widget: {
            type: "design.question",
            data: {
              ...meta,
              body: item.body,
              ...(item.questions?.length ? { questions: item.questions, answered: Boolean(item.answered), turnId: item.turnId ?? null } : {}),
            },
          },
        });
        break;
      case "gate":
      case "handoff":
        entries.push({ ...entry, widget: { type: "design.gate", data: { ...meta, kind: item.kind, body: item.body } } });
        break;
      case "error":
        entries.push({ ...entry, widget: { type: "error", data: { ...meta, body: item.body } } });
        break;
    }
  }
  return entries;
}
