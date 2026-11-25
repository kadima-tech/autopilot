import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { EventStore, type StreamMessage } from "./store";
import { publishBridged } from "./stream-bridge";

async function harness() {
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const published: StreamMessage[] = [];
  store.bus.on("message", (message: StreamMessage) => published.push(message));
  return { db, store, published };
}

test("a chat row another process stored is published in full by its seq", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  // Written without publishing, as the Rust server's insert is from here.
  const stored = await store.appendChat({ surface: "planning", id: "pconv_1" }, "pturn_1", "memory.corrected", { kind: "corrected" }, { db });
  assert.equal(published.length, 0);

  assert.equal(await publishBridged(store, JSON.stringify({ kind: "chat", seq: stored.seq })), true);
  assert.deepEqual(published, [{ kind: "chat", seq: stored.seq, surface: "planning", id: "pconv_1", event: stored }]);
});

test("a workstream row is not published by its seq, and a missing row publishes nothing", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  const row = await db.one<{ seq: string }>(
    `insert into events (workstream_id, run_id, type, payload, actor_id, chat_surface, chat_id)
     values (null, null, 'agent.message', '{}'::jsonb, 'x', 'workstream', 'ws_1') returning seq`,
  );
  assert.equal(await publishBridged(store, JSON.stringify({ kind: "chat", seq: Number(row!.seq) })), false);
  assert.equal(await publishBridged(store, JSON.stringify({ kind: "chat", seq: 999_999 })), false);
  assert.equal(published.length, 0);
});

test("refresh hints are published as they are, and anything else is ignored", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  assert.equal(await publishBridged(store, '{"kind":"projects"}'), true);
  assert.equal(await publishBridged(store, '{"kind":"planning","projectId":"p1","conversationId":"c1"}'), true);
  assert.equal(await publishBridged(store, '{"kind":"workstream","workstream":{}}'), false);
  assert.equal(await publishBridged(store, "not json"), false);
  assert.deepEqual(published, [{ kind: "projects" }, { kind: "planning", projectId: "p1", conversationId: "c1" }]);
});
