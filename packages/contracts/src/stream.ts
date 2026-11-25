/**
 * Messages published through Postgres for whichever process serves
 * `/api/stream`.
 *
 * A writer sends `NOTIFY` on `STREAM_NOTIFY_CHANNEL` inside the transaction
 * that made the change, so a rolled-back write is never announced. Payloads
 * stay small (Postgres caps them at 8000 bytes): a stored chat row travels as
 * a pointer to its `seq`, which the listener reads back and publishes in full;
 * a refresh hint travels as it is. The Rust server writes these
 * (`crates/contracts/src/stream.rs`); the TypeScript API, which still serves
 * the stream, reads them.
 */

export const STREAM_NOTIFY_CHANNEL = "autopilot_stream";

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

export type BridgedStreamMessage =
  /** A stored chat row: read it back by `seq` and publish it. */
  | { kind: "chat-row"; seq: number }
  /** A chat's turn or cards changed without a stored row; clients refetch its view. */
  | { kind: "chat"; surface: string; id: string }
  | ({ kind: StreamHintKind } & Record<string, unknown>);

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
  if (message.kind === "chat") {
    if (typeof message.seq === "number" && Number.isSafeInteger(message.seq) && message.seq > 0) {
      return { kind: "chat-row", seq: message.seq };
    }
    if (typeof message.surface === "string" && typeof message.id === "string") {
      return { kind: "chat", surface: message.surface, id: message.id };
    }
    return null;
  }
  return (STREAM_HINT_KINDS as readonly unknown[]).includes(message.kind)
    ? (message as BridgedStreamMessage)
    : null;
}
