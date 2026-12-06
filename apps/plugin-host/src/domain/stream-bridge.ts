import {
  STREAM_API_NOTIFY_CHANNEL,
  STREAM_NOTIFY_MAX_BYTES,
  chatPointer,
  eventPointer,
  noteCapturePointer,
  wholeMessage,
  workstreamPointer,
} from "@autopilot/contracts";
import type { Db } from "../db";
import type { StreamMessage } from "./store";

// What the built-in plugins publish on the host's store reaches the Rust
// server's `/api/stream` through Postgres (`NOTIFY autopilot_stream_api`).
// See `packages/contracts/src/stream.ts`.

/**
 * `message` for the Rust server: whole when it fits in a notification, so it
 * publishes exactly what was published here; otherwise a pointer it reads
 * back, which yields the row (immutable) or the view as it is by then.
 */
export function bridgedPayload(message: StreamMessage): string {
  const whole = JSON.stringify(wholeMessage(message));
  return Buffer.byteLength(whole) <= STREAM_NOTIFY_MAX_BYTES ? whole : JSON.stringify(pointer(message));
}

function pointer(message: StreamMessage): Record<string, unknown> {
  switch (message.kind) {
    case "event":
      return eventPointer(message.seq);
    case "workstream":
      return workstreamPointer(message.workstream.id);
    case "note-capture":
      return noteCapturePointer(message.capture.id);
    case "chat":
      return message.event ? chatPointer(message.seq) : { kind: "chat", surface: message.surface, id: message.id };
    default:
      return message;
  }
}

/**
 * Send each message the host's store publishes to the Rust server, one at a
 * time in the order they were published, so a hint never overtakes the row
 * it follows; each is sent after the write it announces committed.
 */
export function forwardToStream(
  db: Db,
  log: (message: string) => void = (message) => console.warn(message),
  channel: string = STREAM_API_NOTIFY_CHANNEL,
): (message: StreamMessage) => void {
  let queue: Promise<unknown> = Promise.resolve();
  return (message) => {
    const payload = bridgedPayload(message);
    queue = queue
      .then(() => db.one(`select pg_notify($1, $2)`, [channel, payload]))
      .catch((error) => log(`[plugin host] stream: could not announce a ${message.kind} message: ${error instanceof Error ? error.message : String(error)}`));
  };
}
