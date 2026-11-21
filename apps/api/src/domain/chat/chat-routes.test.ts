import assert from "node:assert/strict";
import http from "node:http";
import type { AddressInfo } from "node:net";
import test from "node:test";
import Fastify from "fastify";
import { registerChatRoutes } from "../../chat-routes";
import { openMemoryDb, seedAccounts } from "../../db/testing";
import { registerRoutes } from "../../routes";
import { CommandService } from "../commands";
import { PlanningService } from "../planning";
import { createChatEngine } from "./create-engine";
import { EventStore } from "../store";

async function fixture(t: { after: (fn: () => Promise<void>) => void }) {
  const db = await seedAccounts(await openMemoryDb());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1', 'One', 'one');
    insert into workstreams (id, project_id, title, branch) values ('ws1', 'p1', 'Work', 'b1');
    insert into runtimes (id, name, token, status, capabilities)
      values ('rt', 'Runtime', 'secret', 'online', '{"adapters":["codex"],"models":["codex/default"]}');
  `);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const planning = new PlanningService(db, store, commands, "/tmp/autopilot-chat-route-tests", "http://localhost");
  const app = Fastify({ logger: false, forceCloseConnections: true });
  registerRoutes(app, {
    db,
    store,
    commands,
    repos: {} as any,
    updates: {} as any,
    changes: {} as any,
    terminals: {} as any,
    noteCaptures: {} as any,
    hub: { runtimeApproved() {}, disconnectRuntime() {} } as any,
  });
  const engine = createChatEngine({ db, store, commands, planning });
  registerChatRoutes(app, { engine });
  await app.listen({ port: 0, host: "127.0.0.1" });
  t.after(async () => {
    await app.close();
    await db.close();
  });
  const port = (app.server.address() as AddressInfo).port;
  return { db, store, planning, commands, engine, app, port };
}

interface Frame {
  id: string | null;
  data: any;
}

/** Reads SSE frames until `until` says stop; resolves with every frame read. */
function readStream(port: number, cursor: number, until: (frames: Frame[]) => boolean): { done: Promise<Frame[]>; frames: Frame[] } {
  const frames: Frame[] = [];
  const done = new Promise<Frame[]>((resolve, reject) => {
    const req = http.get({ host: "127.0.0.1", port, path: `/api/stream?cursor=${cursor}` }, (res) => {
      let buffer = "";
      res.setEncoding("utf8");
      res.on("data", (chunk: string) => {
        buffer += chunk;
        let index: number;
        while ((index = buffer.indexOf("\n\n")) >= 0) {
          const block = buffer.slice(0, index);
          buffer = buffer.slice(index + 2);
          const id = /^id: (.*)$/m.exec(block)?.[1] ?? null;
          const data = /^data: (.*)$/m.exec(block)?.[1];
          if (data === undefined) continue;
          frames.push({ id, data: JSON.parse(data) });
          if (until(frames)) {
            req.destroy();
            resolve(frames);
            return;
          }
        }
      });
    });
    req.on("error", (err) => {
      if ((err as NodeJS.ErrnoException).code !== "ECONNRESET") reject(err);
    });
    setTimeout(() => {
      req.destroy();
      reject(new Error(`stream timed out after ${frames.length} frame(s)`));
    }, 5000).unref();
  });
  return { done, frames };
}

test("the stream replays and streams other chats as kind chat, never as workstream events", async (t) => {
  const { store, port } = await fixture(t);
  await store.append("ws1", [{ type: "run.progress", payload: { runId: "run1", message: "one" } }]);
  const planning = await store.appendChat({ surface: "planning", id: "pm1" }, "t1", "agent.message", { text: "hi" });
  await store.appendChat({ surface: "design", id: "rev1" }, "x1", "agent.thinking", { text: "hmm" });

  const replay = await readStream(port, 0, (frames) => frames.some((frame) => frame.data.kind === "snapshot")).done;
  const replayed = replay.filter((frame) => frame.data.kind === "event" || frame.data.kind === "chat");
  assert.deepEqual(
    replayed.map((frame) => [frame.data.kind, frame.data.surface ?? frame.data.event.workstreamId]),
    [["event", "ws1"], ["chat", "planning"], ["chat", "design"]],
  );
  assert.ok(replayed.every((frame) => frame.id === String(frame.data.seq)), "every row carries its seq as the SSE id");
  const snapshot = replay.find((frame) => frame.data.kind === "snapshot")!.data.snapshot;
  assert.equal(snapshot.cursor, replayed.at(-1)!.data.seq);

  // Live: a workstream event and a chat row after the snapshot.
  const live = readStream(port, snapshot.cursor, (frames) => frames.filter((frame) => frame.data.kind === "event" || frame.data.kind === "chat").length >= 2);
  await new Promise((resolve) => setTimeout(resolve, 100));
  await store.appendChat({ surface: "breakout", id: "bo1" }, "t2", "user.message", { text: "live" });
  await store.append("ws1", [{ type: "agent.message", payload: { runId: "run1", text: "live ws", final: false } }]);
  const liveFrames = (await live.done).filter((frame) => frame.data.kind === "event" || frame.data.kind === "chat");
  assert.deepEqual(liveFrames.map((frame) => frame.data.kind), ["chat", "event"]);
  for (const frame of liveFrames) {
    if (frame.data.kind === "event") assert.equal(frame.data.event.workstreamId, "ws1");
    else assert.equal(frame.data.event.chatId, "bo1");
  }

  // Resuming from a chat row's seq skips everything at or before it.
  const resumed = await readStream(port, planning.seq, (frames) => frames.some((frame) => frame.data.kind === "snapshot")).done;
  assert.deepEqual(
    resumed.filter((frame) => frame.data.kind === "event" || frame.data.kind === "chat").map((frame) => frame.data.seq),
    [planning.seq + 1, ...liveFrames.map((frame) => frame.data.seq)],
  );
});

test("a workstream's trailing activity is live while a worker holds the run", async (t) => {
  const { db, store, app } = await fixture(t);
  await db.exec(`
    insert into tasks (id, workstream_id, title) values ('t1', 'ws1', 'Work');
    insert into runs (id, task_id, workstream_id, adapter, status) values ('run1', 't1', 'ws1', 'codex', 'leased');
  `);
  await store.append("ws1", [
    { type: "user.message", payload: { runId: "run1", text: "Fix the bug", attachments: [] } },
    { type: "tool.call", payload: { runId: "run1", name: "bash", args: {}, ok: true, output: "ok" } },
  ]);
  const activity = async () =>
    (await app.inject({ method: "GET", url: "/api/chat/workstream/ws1" })).json().entries.at(-1).activity;
  assert.equal((await activity()).live, true);
  await db.exec(`update runs set status = 'completed' where id = 'run1'`);
  assert.notEqual((await activity()).live, true);
});

test("a workstream page keeps an activity burst whole across pagination", async (t) => {
  const { store, app } = await fixture(t);
  await store.append("ws1", [
    { type: "user.message", payload: { runId: "run1", text: "Fix the bug", attachments: [] } },
    ...Array.from({ length: 5 }, (_, i) => ({
      type: "run.progress" as const,
      payload: { runId: "run1", message: `step ${i + 1}` },
    })),
  ]);

  // The newest page starts inside the burst; it grows back to the first action
  // so the transcript shows one group instead of one per page.
  const newest = (await app.inject({ method: "GET", url: "/api/chat/workstream/ws1?limit=2" })).json();
  assert.deepEqual(newest.entries.map((entry: any) => entry.kind), ["activity"]);
  assert.equal(newest.entries[0].activity.events, 5);
  assert.equal(newest.hasOlder, true);

  const older = (await app.inject({
    method: "GET",
    url: `/api/chat/workstream/ws1?limit=2&before=${newest.entries[0].seq}`,
  })).json();
  assert.deepEqual(older.entries.map((entry: any) => [entry.kind, entry.text]), [["text", "Fix the bug"]]);
  assert.equal(older.hasOlder, false);
});

test("GET /api/chat returns projected entries per surface and rejects unknown chats", async (t) => {
  const { store, planning, app } = await fixture(t);
  await store.append("ws1", [
    { type: "user.message", payload: { runId: "run1", text: "Fix the bug", attachments: [] } },
    { type: "agent.thinking", payload: { runId: "run1", text: "Looking" } },
    { type: "tool.call", payload: { runId: "run1", name: "bash", args: {}, ok: true, output: "ok" } },
    { type: "agent.message", payload: { runId: "run1", text: "Fixed", final: false } },
  ]);
  const ws = (await app.inject({ method: "GET", url: "/api/chat/workstream/ws1" })).json();
  assert.deepEqual(ws.ref, { surface: "workstream", id: "ws1" });
  assert.deepEqual(ws.entries.map((entry: any) => entry.kind), ["text", "activity", "text"]);
  assert.equal(ws.entries[1].activity.events, 2);
  assert.equal(ws.hasOlder, false);

  const paged = (await app.inject({ method: "GET", url: "/api/chat/workstream/ws1?limit=1" })).json();
  assert.equal(paged.entries.length, 1);
  assert.equal(paged.hasOlder, true);
  const older = (await app.inject({ method: "GET", url: `/api/chat/workstream/ws1?limit=1&before=${paged.entries[0].seq}` })).json();
  assert.equal(older.entries[0].kind, "activity");

  const conversation = await planning.create("p1");
  await planning.message(conversation.id, { text: "Plan the release", requestId: "r1" });
  const pm = (await app.inject({ method: "GET", url: `/api/chat/planning/${conversation.id}` })).json();
  assert.deepEqual(pm.entries.map((entry: any) => [entry.role, entry.text]), [["user", "Plan the release"]]);
  assert.equal(pm.turn.status, "queued");
  assert.equal((await app.inject({ method: "GET", url: `/api/chat/breakout/${conversation.id}` })).statusCode, 404);

  assert.equal((await app.inject({ method: "GET", url: "/api/chat/workstream/missing" })).statusCode, 404);
  assert.equal((await app.inject({ method: "GET", url: "/api/chat/design/missing" })).statusCode, 404);
  assert.equal((await app.inject({ method: "GET", url: "/api/chat/unknown/x" })).statusCode, 404);
  assert.equal((await app.inject({ method: "GET", url: "/api/chat/workstream/ws1?limit=0" })).statusCode, 400);
});
