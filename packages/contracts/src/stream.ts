/**
 * Messages published through Postgres for whichever process serves
 * `/api/stream`.
 *
 * A writer sends `NOTIFY` on `STREAM_NOTIFY_CHANNEL` inside the transaction
 * that made the change, so a rolled-back write is never announced. Payloads
 * stay small (Postgres caps them at 8000 bytes): a stored chat or workstream
 * row travels as a pointer to its `seq`, and a refreshed workstream
 * projection as its id; the listener reads them back and publishes them in
 * full. A refresh hint travels as it is. The Rust server writes these
 * (`crates/contracts/src/stream.rs`). Whichever process serves the stream
 * (`AUTOPILOT_STREAM`) reads them: the TypeScript API on this channel, or the
 * Rust server on both, since this API then publishes its own messages on
 * `STREAM_API_NOTIFY_CHANNEL`, each whole when it fits (`wholeMessage`) and
 * as a pointer otherwise.
 *
 * A `runtime-control` message is not for clients: it tells the TypeScript
 * worker hub about a decision the Rust server made about one runtime, or
 * that a run was cancelled and the worker holding its lease must stop. A `ticket-access` message
 * tells its planning service that a project was granted a value. A
 * `plugins-changed` message says the Rust plugin host reloaded the plugins in
 * effect (`AUTOPILOT_PLUGIN_HOST=rust`), so the API reloads its own copy.
 */

export const STREAM_NOTIFY_CHANNEL = "autopilot_stream";

/**
 * Where this API publishes its own messages when the Rust server serves the
 * stream; its bridge does not listen here, so it never republishes them.
 */
export const STREAM_API_NOTIFY_CHANNEL = "autopilot_stream_api";

/** Postgres refuses a payload of 8000 bytes or more. */
export const STREAM_NOTIFY_MAX_BYTES = 7999;

export const chatPointer = (seq: number) => ({ kind: "chat", seq });
export const eventPointer = (seq: number) => ({ kind: "event", seq });
export const workstreamPointer = (workstreamId: string) => ({ kind: "workstream", workstreamId });
export const noteCapturePointer = (captureId: string) => ({ kind: "note-capture", captureId });
/** A client message sent whole, when it fits: the listener publishes it as it is, never reading anything back. */
export const wholeMessage = (message: { kind: string }) => ({ kind: "message", message });

/** Refresh hints: idempotent, small, and meaningful to an open client as they are. */
export const STREAM_HINT_KINDS = [
  "planning",
  "design",
  "board",
  "notes",
  "note-captures",
  "projects",
  "runtime",
  "workspace",
  "canvas",
] as const;
export type StreamHintKind = (typeof STREAM_HINT_KINDS)[number];

/** What the worker hub does about one runtime after another process decided about it. */
export const RUNTIME_CONTROL_ACTIONS = ["approved", "limit", "disconnect", "push-vault", "cancel-run", "release-workspaces"] as const;
export type RuntimeControlAction = (typeof RUNTIME_CONTROL_ACTIONS)[number];

export type RuntimeControlMessage =
  | {
      kind: "runtime-control";
      runtimeId: string;
      /** `approved`: trust the open connection; `limit`: reread its agent limit; `disconnect`: close it with `code` and `reason`. */
      action: Exclude<RuntimeControlAction, "push-vault" | "cancel-run" | "release-workspaces">;
      code?: number;
      reason?: string;
    }
  /** The vault or a subscription account changed: send every approved connection a fresh vault copy. */
  | { kind: "runtime-control"; action: "push-vault" }
  /** A run was cancelled: tell the worker holding its lease to stop. */
  | { kind: "runtime-control"; action: "cancel-run"; runId: string }
  /** Finished workstreams: the workers that keep their own checkouts or desktops remove theirs. */
  | { kind: "runtime-control"; action: "release-workspaces"; workstreamIds: string[] };

/** A project was granted a value: start the tickets it unblocked (`ticketAccessChanged`). */
export interface TicketAccessMessage {
  kind: "ticket-access";
  projectId: string;
}

/**
 * A reply reached an asking agent whose turns this API still runs (the Head
 * of Product): start its turn for the replies it has not read
 * (`AgentThreads.wake`). The Rust chat engine sends it when a PM turn it
 * finished answered another agent's question.
 */
export interface AgentWakeMessage {
  kind: "agent-wake";
  surface: string;
  id: string;
}

/** The Rust plugin host reloaded the plugins in effect: reload the API's copy of their registries. */
export interface PluginsChangedMessage {
  kind: "plugins-changed";
}

/**
 * A workstream run ended and the Rust server finished its completion: the chat
 * engine delivers the chat's next pending message (`turnEnded`). It follows the
 * completion's rows on the channel, so every event of the run is published first.
 */
export interface TurnEndedMessage {
  kind: "turn-ended";
  surface: string;
  id: string;
  status: string;
}

export type BridgedStreamMessage =
  | RuntimeControlMessage
  | TicketAccessMessage
  | AgentWakeMessage
  | PluginsChangedMessage
  | TurnEndedMessage
  /** A stored chat row: read it back by `seq` and publish it. */
  | { kind: "chat-row"; seq: number }
  /** A stored workstream row: read it back by `seq` and publish it as `kind: "event"`. */
  | { kind: "event-row"; seq: number }
  /** A workstream's projection changed: read its view and publish it as `kind: "workstream"`. */
  | { kind: "workstream-view"; workstreamId: string }
  /** A note capture changed: read its view and publish it as `kind: "note-capture"`. */
  | { kind: "note-capture-view"; captureId: string }
  /** A client message sent whole: publish it as it is. */
  | { kind: "message"; message: { kind: string } & Record<string, unknown> }
  /** A chat's turn or cards changed without a stored row; clients refetch its view. */
  | { kind: "chat"; surface: string; id: string }
  | ({ kind: StreamHintKind } & Record<string, unknown>);

const isSeq = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value > 0;

/** A notification's payload as a message to publish, or null for anything else. */
export function readBridgedMessage(payload: string): BridgedStreamMessage | null {
  let value: unknown;
  try {
    value = JSON.parse(payload);
  } catch {
    return null;
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const message = value as Record<string, unknown>;
  if (message.kind === "runtime-control") {
    if (message.action === "push-vault") return { kind: "runtime-control", action: "push-vault" };
    if (message.action === "cancel-run") {
      return typeof message.runId === "string" && message.runId ? { kind: "runtime-control", action: "cancel-run", runId: message.runId } : null;
    }
    if (message.action === "release-workspaces") {
      const ids = Array.isArray(message.workstreamIds) ? message.workstreamIds.filter((id): id is string => typeof id === "string" && id !== "") : [];
      return ids.length ? { kind: "runtime-control", action: "release-workspaces", workstreamIds: ids } : null;
    }
    if (typeof message.runtimeId !== "string" || !message.runtimeId) return null;
    if (!(RUNTIME_CONTROL_ACTIONS as readonly unknown[]).includes(message.action)) return null;
    return {
      kind: "runtime-control",
      runtimeId: message.runtimeId,
      action: message.action as Exclude<RuntimeControlAction, "push-vault" | "cancel-run" | "release-workspaces">,
      ...(typeof message.code === "number" ? { code: message.code } : {}),
      ...(typeof message.reason === "string" ? { reason: message.reason } : {}),
    };
  }
  if (message.kind === "ticket-access") {
    return typeof message.projectId === "string" && message.projectId ? { kind: "ticket-access", projectId: message.projectId } : null;
  }
  if (message.kind === "agent-wake") {
    return typeof message.surface === "string" && message.surface && typeof message.id === "string" && message.id
      ? { kind: "agent-wake", surface: message.surface, id: message.id }
      : null;
  }
  if (message.kind === "plugins-changed") return { kind: "plugins-changed" };
  if (message.kind === "turn-ended") {
    const field = (key: string) => (typeof message[key] === "string" && message[key] ? (message[key] as string) : null);
    const [surface, id, status] = [field("surface"), field("id"), field("status")];
    return surface && id && status ? { kind: "turn-ended", surface, id, status } : null;
  }
  if (message.kind === "event") return isSeq(message.seq) ? { kind: "event-row", seq: message.seq } : null;
  if (message.kind === "workstream") {
    return typeof message.workstreamId === "string" && message.workstreamId
      ? { kind: "workstream-view", workstreamId: message.workstreamId }
      : null;
  }
  if (message.kind === "note-capture") {
    return typeof message.captureId === "string" && message.captureId ? { kind: "note-capture-view", captureId: message.captureId } : null;
  }
  if (message.kind === "message") {
    const whole = message.message as Record<string, unknown> | null;
    return whole && typeof whole === "object" && !Array.isArray(whole) && typeof whole.kind === "string"
      ? { kind: "message", message: whole as { kind: string } & Record<string, unknown> }
      : null;
  }
  if (message.kind === "chat") {
    if (isSeq(message.seq)) return { kind: "chat-row", seq: message.seq };
    if (typeof message.surface === "string" && typeof message.id === "string") {
      return { kind: "chat", surface: message.surface, id: message.id };
    }
    return null;
  }
  return (STREAM_HINT_KINDS as readonly unknown[]).includes(message.kind)
    ? (message as BridgedStreamMessage)
    : null;
}
