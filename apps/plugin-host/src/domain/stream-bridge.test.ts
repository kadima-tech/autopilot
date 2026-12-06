import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { EventStore, type StreamMessage } from "./store";
import { STREAM_API_NOTIFY_CHANNEL, STREAM_NOTIFY_MAX_BYTES } from "@autopilot/contracts";
import type { Db } from "../db";
import { forwardToStream } from "./stream-bridge";

async function harness() {
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const published: StreamMessage[] = [];
  store.bus.on("message", (message: StreamMessage) => published.push(message));
  return { db, store, published };
}

test("with the Rust stream, the host's messages go to the server in order, whole when they fit and as pointers otherwise", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  const sent: unknown[][] = [];
  // Earlier sends answer slower, so only the queue keeps them in order.
  let delay = 30;
  const notifier = {
    one: async (_sql: string, params: unknown[]) => {
      await new Promise((resolve) => setTimeout(resolve, (delay = Math.max(0, delay - 10))));
      sent.push(params);
      return null;
    },
  } as unknown as Db;
  store.forwardTo(forwardToStream(notifier));
  const event = { seq: 5, surface: "planning", chatId: "c1", turnId: null, type: "memory.corrected", payload: {}, actorId: "x", createdAt: "2026-01-01T00:00:00.000Z" } as const;
  const huge = { ...event, seq: 6, payload: { reason: "x".repeat(STREAM_NOTIFY_MAX_BYTES) } };
  const messages: StreamMessage[] = [
    { kind: "chat", seq: 5, surface: "planning", id: "c1", event },
    { kind: "planning", projectId: "p1", conversationId: "c1" },
    { kind: "chat", seq: 6, surface: "planning", id: "c1", event: huge },
    { kind: "projects" },
  ];
  for (const message of messages) store.publish(message);
  assert.deepEqual(published, messages);
  while (sent.length < messages.length) await new Promise((resolve) => setTimeout(resolve, 5));
  assert.deepEqual(sent.map(([channel]) => channel), Array(messages.length).fill(STREAM_API_NOTIFY_CHANNEL));
  assert.deepEqual(sent.map(([, payload]) => JSON.parse(String(payload))), [
    { kind: "message", message: messages[0] },
    { kind: "message", message: messages[1] },
    { kind: "chat", seq: 6 },
    { kind: "message", message: messages[3] },
  ]);
});
