import { randomUUID } from "node:crypto";
import pg from "pg";
import {
  STREAM_API_NOTIFY_CHANNEL,
  STREAM_NOTIFY_CHANNEL,
  STREAM_NOTIFY_MAX_BYTES,
  chatPointer,
  eventPointer,
  noteCapturePointer,
  readBridgedMessage,
  wholeMessage,
  workstreamPointer,
  type ChatRef,
  type RuntimeControlMessage,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { ticketAccessChanged } from "./discovery-requests";
import type { EventStore, StreamMessage } from "./store";

/**
 * Publish what another process announced through Postgres.
 *
 * The Rust server (apps/server) writes to the same database and sends
 * `NOTIFY autopilot_stream` in the transaction that made the change; this
 * API listens and publishes each message on its bus like its own, for its
 * in-process consumers (the worker hub, PM reports, agent threads) and, with
 * `AUTOPILOT_STREAM=typescript`, for `/api/stream`. See
 * `packages/contracts/src/stream.ts`.
 */
export type RuntimeControlHandler = (message: RuntimeControlMessage) => void | Promise<void>;

/** Starts an asking agent's turn for its unread replies (`AgentThreads.wake`); set once the planning service exists. */
let agentWaker: ((ref: ChatRef) => Promise<void>) | null = null;

export function setAgentWaker(waker: (ref: ChatRef) => Promise<void>) {
  agentWaker = waker;
}

export async function publishBridged(
  store: EventStore,
  payload: string,
  runtimeControl?: RuntimeControlHandler,
  pluginsChanged?: () => Promise<void>,
  barrierReached?: (id: string) => void,
): Promise<boolean> {
  const message = readBridgedMessage(payload);
  if (!message) return false;
  if (message.kind === "barrier") {
    barrierReached?.(message.id);
    return Boolean(barrierReached);
  }
  if (message.kind === "plugins-changed") {
    if (!pluginsChanged) return false;
    await pluginsChanged();
    return true;
  }
  if (message.kind === "runtime-control") {
    if (!runtimeControl) return false;
    await runtimeControl(message);
    return true;
  }
  if (message.kind === "agent-wake") {
    await agentWaker?.({ surface: message.surface, id: message.id } as ChatRef).catch(() => {});
    return true;
  }
  if (message.kind === "ticket-access") {
    await ticketAccessChanged(message.projectId).catch(() => {});
    return true;
  }
  if (message.kind === "chat-row") return store.publishStoredChat(message.seq);
  if (message.kind === "event-row") return store.publishStoredEvent(message.seq);
  if (message.kind === "workstream-view") return store.publishStoredWorkstream(message.workstreamId);
  // Only this API captures notes, so no other process announces a capture.
  if (message.kind === "note-capture-view") return false;
  store.bus.emit("message", (message.kind === "message" ? message.message : message) as StreamMessage);
  return true;
}

/**
 * Hold a connection that listens on the channel, reconnecting with backoff.
 * Messages sent while it reconnects are missed live: a stored chat row is
 * still in the database, so a client sees it when it next reads the chat.
 */
export function listenForBridgedMessages(
  url: string,
  store: EventStore,
  log: (message: string) => void = (message) => console.warn(message),
): {
  stop(): void;
  onRuntimeControl(handler: RuntimeControlHandler, reconcile: () => Promise<void>): void;
  onPluginsChanged(handler: () => Promise<void>): void;
  /**
   * Resolves once every announcement committed before the call has been
   * published here (or after `timeoutMs` when the listener cannot hear it).
   */
  barrier(timeoutMs?: number): Promise<void>;
} {
  const barriers = new Map<string, () => void>();
  const barrierReached = (id: string) => {
    barriers.get(id)?.();
    barriers.delete(id);
  };
  let stopped = false;
  // Set once the worker hub exists; a runtime decision before then has no live connection to act on.
  let runtimeControl: RuntimeControlHandler | undefined;
  let reconcileRuntimes: (() => Promise<void>) | undefined;
  let pluginsChanged: (() => Promise<void>) | undefined;
  let client: pg.Client | null = null;
  let retry: NodeJS.Timeout | null = null;
  let delay = 500;
  // Published one at a time, in the order Postgres delivered them: a chat row
  // is read back before it is published, and a hint sent after it in the same
  // transaction must not overtake it.
  let queue: Promise<unknown> = Promise.resolve();

  const reconnect = (why: string) => {
    if (stopped || retry) return;
    log(`[api] stream bridge: ${why}; reconnecting in ${delay}ms`);
    const current = client;
    client = null;
    void current?.end().catch(() => undefined);
    retry = setTimeout(() => {
      retry = null;
      void connect();
    }, delay);
    retry.unref?.();
    delay = Math.min(delay * 2, 30_000);
  };

  const enqueue = (apply: () => Promise<unknown>) => {
    queue = queue.then(apply).catch((error) => {
      // Runtime decisions cannot be discarded like a refresh hint: retry
      // from persisted state even if the listening connection is healthy.
      reconnect(`could not apply a message: ${error instanceof Error ? error.message : String(error)}`);
    });
  };

  const connect = async () => {
    const next = new pg.Client({ connectionString: url });
    next.on("notification", (notification) => {
      const payload = notification.payload;
      if (notification.channel !== STREAM_NOTIFY_CHANNEL || !payload) return;
      enqueue(() => publishBridged(store, payload, runtimeControl, pluginsChanged, barrierReached));
    });
    next.on("error", (error) => reconnect(error.message));
    next.on("end", () => reconnect("the connection closed"));
    try {
      await next.connect();
      await next.query(`listen ${STREAM_NOTIFY_CHANNEL}`);
      if (stopped) {
        await next.end();
        return;
      }
      client = next;
      delay = 500;
      // NOTIFY has no replay. Recover approval/limit changes committed while
      // disconnected before relying on future notifications again.
      enqueue(async () => reconcileRuntimes?.());
    } catch (error) {
      await next.end().catch(() => undefined);
      reconnect(error instanceof Error ? error.message : String(error));
    }
  };

  void connect();
  return {
    onRuntimeControl(handler, reconcile) {
      runtimeControl = handler;
      reconcileRuntimes = reconcile;
      if (client) enqueue(reconcile);
    },
    onPluginsChanged(handler) {
      pluginsChanged = handler;
    },
    async barrier(timeoutMs = 10_000) {
      const listening = client;
      if (!listening) return;
      const id = randomUUID();
      const reached = new Promise<void>((resolve) => {
        const timer = setTimeout(() => {
          barriers.delete(id);
          resolve();
        }, timeoutMs);
        timer.unref?.();
        barriers.set(id, () => {
          clearTimeout(timer);
          resolve();
        });
      });
      // Sent on the listening connection itself, which hears its own notifications after those committed before it.
      await listening.query(`select pg_notify($1, $2)`, [STREAM_NOTIFY_CHANNEL, JSON.stringify({ kind: "barrier", id })]).catch(() => barrierReached(id));
      await reached;
    },
    stop() {
      stopped = true;
      if (retry) clearTimeout(retry);
      void client?.end().catch(() => undefined);
      client = null;
    },
  };
}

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
 * With `AUTOPILOT_STREAM=rust` the Rust server serves `/api/stream`, so this
 * API's messages go to it through Postgres. They are sent one at a time, in
 * the order they were published, so a hint never overtakes the row it
 * follows; each is sent after the write it announces committed.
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
      .catch((error) => log(`[api] stream: could not announce a ${message.kind} message: ${error instanceof Error ? error.message : String(error)}`));
  };
}
