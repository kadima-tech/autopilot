import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { EventStore, type StreamMessage } from "./store";
import { STREAM_API_NOTIFY_CHANNEL, STREAM_NOTIFY_MAX_BYTES } from "@autopilot/contracts";
import type { Db } from "../db";
import { forwardToStream, publishBridged } from "./stream-bridge";
import { setTicketRequester } from "./discovery-requests";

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

test("a workstream row and its refreshed projection are published as the store's own append publishes them", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('p_bridge', 'Bridge', 'bridge')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws_bridge', 'p_bridge', 'Bridge', 'bridge')`);
  const [stored] = await store.appendRaw("ws_bridge", [{ type: "workstream.archived", payload: { reason: "elsewhere" } }]);
  assert.equal(published.length, 0);

  assert.equal(await publishBridged(store, JSON.stringify({ kind: "event", seq: stored!.seq })), true);
  assert.equal(await publishBridged(store, JSON.stringify({ kind: "workstream", workstreamId: "ws_bridge" })), true);
  assert.deepEqual(published[0], { kind: "event", seq: stored!.seq, event: stored });
  assert.equal(published[1]!.kind === "workstream" && published[1]!.workstream.id, "ws_bridge");

  assert.equal(await publishBridged(store, JSON.stringify({ kind: "workstream", workstreamId: "ws_missing" })), false);
  assert.equal(await publishBridged(store, JSON.stringify({ kind: "event", seq: 999_999 })), false);
  assert.equal(published.length, 2);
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

test("a runtime decision goes to the worker hub, never to clients", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  const handled: unknown[] = [];
  const hub = (message: unknown) => {
    handled.push(message);
  };
  const disconnect = '{"kind":"runtime-control","runtimeId":"rt_1","action":"disconnect","code":4003,"reason":"runtime rejected"}';
  assert.equal(await publishBridged(store, disconnect, hub), true);
  assert.equal(await publishBridged(store, '{"kind":"runtime-control","runtimeId":"rt_1","action":"limit"}', hub), true);
  // Before the hub exists there is no connection to act on; a malformed one is ignored.
  assert.equal(await publishBridged(store, disconnect), false);
  assert.equal(await publishBridged(store, '{"kind":"runtime-control","runtimeId":"rt_1","action":"explode"}', hub), false);
  assert.equal(await publishBridged(store, '{"kind":"runtime-control","action":"approved"}', hub), false);
  // A vault push is install-wide: it names no runtime.
  assert.equal(await publishBridged(store, '{"kind":"runtime-control","action":"push-vault"}', hub), true);
  // A cancellation names the run; the hub finds the worker holding its lease.
  assert.equal(await publishBridged(store, '{"kind":"runtime-control","action":"cancel-run","runId":"run_1"}', hub), true);
  assert.equal(await publishBridged(store, '{"kind":"runtime-control","action":"cancel-run"}', hub), false);
  assert.deepEqual(handled, [
    { kind: "runtime-control", runtimeId: "rt_1", action: "disconnect", code: 4003, reason: "runtime rejected" },
    { kind: "runtime-control", runtimeId: "rt_1", action: "limit" },
    { kind: "runtime-control", action: "push-vault" },
    { kind: "runtime-control", action: "cancel-run", runId: "run_1" },
  ]);
  assert.deepEqual(published, []);
});

test("a granted value resumes the project's blocked tickets, never reaching clients", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => {
    setTicketRequester(null);
    return db.close();
  });
  const resumed: string[] = [];
  setTicketRequester({ request: async () => [], resume: async (projectId) => void resumed.push(projectId) });
  assert.equal(await publishBridged(store, '{"kind":"ticket-access","projectId":"p1"}'), true);
  assert.deepEqual(resumed, ["p1"]);
  assert.deepEqual(published, []);
});

test("the Rust plugin host's reload reloads this API's copy of the plugins, never reaching clients", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  let reloads = 0;
  const payload = JSON.stringify({ kind: "plugins-changed" });
  assert.equal(await publishBridged(store, payload), false, "without a runtime copy there is nothing to reload");
  assert.equal(await publishBridged(store, payload, undefined, async () => void reloads++), true);
  assert.equal(reloads, 1);
  assert.deepEqual(published, []);
});

test("with the Rust stream, this API's messages go to it in order, whole when they fit and as pointers otherwise", async (t) => {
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

test("what another process announced is published here but never sent back", async (t) => {
  const { db, store, published } = await harness();
  t.after(() => db.close());
  const forwarded: StreamMessage[] = [];
  store.forwardTo((message) => forwarded.push(message));
  const stored = await store.appendChat({ surface: "planning", id: "pconv_1" }, null, "memory.corrected", {}, { db });
  assert.equal(await publishBridged(store, JSON.stringify({ kind: "chat", seq: stored.seq })), true);
  assert.equal(await publishBridged(store, '{"kind":"message","message":{"kind":"board"}}'), true);
  assert.equal(await publishBridged(store, '{"kind":"note-capture","captureId":"ncap_1"}'), false);
  assert.deepEqual(published.map((message) => message.kind), ["chat", "board"]);
  assert.deepEqual(forwarded, []);
});
