/**
 * Messages published through Postgres for the Rust server's `/api/stream`
 * (`crates/contracts/src/stream.rs`, which also reads them).
 *
 * A writer sends `NOTIFY` inside the transaction that made the change, so a
 * rolled-back write is never announced. Payloads stay small (Postgres caps
 * them at 8000 bytes): a stored chat or workstream row travels as a pointer to
 * its `seq`, a refreshed workstream projection as its id, and anything else
 * whole (`wholeMessage`). The plugin host publishes what its plugins announce
 * on `STREAM_API_NOTIFY_CHANNEL` this way (`forwardToStream` in
 * `apps/plugin-host`).
 */

export const STREAM_NOTIFY_CHANNEL = "autopilot_stream";

/** Where the plugin host publishes what its plugins announce. */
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

/** What the worker hub tells the workers after a change that committed (`runtime-control`, never for clients). */
export const RUNTIME_CONTROL_ACTIONS = ["cancel-run", "release-workspaces"] as const;
export type RuntimeControlAction = (typeof RUNTIME_CONTROL_ACTIONS)[number];
