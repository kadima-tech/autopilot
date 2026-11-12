import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { bootSchema, type Db } from "../../db";
import {
  CHAT_STORE_BACKFILL_MARKER,
  CHAT_STORE_PLANNING_MARKER,
  migrateChatStore,
} from "../../db/chat-store-migration";
import { openMemoryDb, wrapPglite } from "../../db/testing";
import { EventStore, type StreamMessage } from "../store";
import { LEGACY_PLANNING_TURNS } from "./legacy-schema.fixture";

const quiet = { log: () => {} };

/** The pre-S1 planning event table, exactly as the old SCHEMA created it. */
const LEGACY_PLANNING_EVENTS = `
create table planning_events (
 seq bigserial primary key, conversation_id text not null references planning_conversations(id) on delete cascade,
 turn_id text references planning_turns(id), type text not null, payload jsonb not null,
 created_at timestamptz not null default now()
);
create index planning_events_conversation on planning_events(conversation_id,seq);`;

/**
 * A database as an install had it before the chat store: current tables, the
 * old planning_events table, events rows without chat columns and no markers.
 */
async function legacyDb(): Promise<Db> {
  const client = new PGlite();
  await client.waitReady;
  const db = wrapPglite(client);
  await bootSchema(db);
  await db.exec(`
    ${LEGACY_PLANNING_TURNS}
    ${LEGACY_PLANNING_EVENTS}
    insert into projects (id, name, slug) values ('p1', 'One', 'one');
    insert into workstreams (id, project_id, title, branch) values ('ws1', 'p1', 'Work', 'b1');
    insert into planning_conversations (id, project_id, title, kind) values
      ('pm1', 'p1', 'PM', 'pm'), ('bo1', 'p1', 'Breakout', 'breakout'), ('mcp1', 'p1', 'External', 'mcp');
    insert into planning_turns (id, conversation_id, request_key, adapter, model) values
      ('t1', 'pm1', 'r1', 'codex', 'm'), ('t2', 'bo1', 'r2', 'codex', 'm');
  `);
  // Interleave workstream and planning writes so the migrated order is not trivially the insert order.
  for (let i = 0; i < 6; i += 1) {
    await db.rows(
      `insert into events (workstream_id, run_id, type, payload) values ('ws1', $1, 'run.progress', $2::jsonb)`,
      [i % 2 ? "run1" : null, JSON.stringify({ message: `ws ${i}` })],
    );
    await db.rows(
      `insert into planning_events (conversation_id, turn_id, type, payload, created_at)
       values ($1, $2, 'user.message', $3::jsonb, now() - ($4 || ' minutes')::interval)`,
      [i % 3 === 1 ? "bo1" : i % 3 === 2 ? "mcp1" : "pm1", i % 3 === 1 ? "t2" : i % 3 === 0 ? "t1" : null, JSON.stringify({ text: `pm ${i}` }), String(60 - i)],
    );
  }
  await db.exec(`delete from schema_markers; update events set chat_surface = null, chat_id = null, turn_id = null`);
  return db;
}

async function snapshot(db: Db) {
  return db.rows(
    `select seq::int, workstream_id, run_id, chat_surface, chat_id, turn_id, type, payload from events order by seq`,
  );
}

test("a fresh database has no planning_events and only the backfill marker after boot", async () => {
  const db = await openMemoryDb();
  try {
    assert.equal((await db.one(`select to_regclass('planning_events')::text as t`))?.t, null);
    const markers = await db.rows<{ id: string }>(`select id from schema_markers order by id`);
    assert.deepEqual(markers.map((row) => row.id), [CHAT_STORE_BACKFILL_MARKER].sort());
    assert.deepEqual(await migrateChatStore(db, quiet), { planningMoved: 0, workstreamBackfilled: 0 });
  } finally {
    await db.close();
  }
});

test("legacy planning_events move into events in order, per surface, and are kept as a legacy copy", async () => {
  const db = await legacyDb();
  try {
    const before = await db.one<{ max: number }>(`select max(seq)::int as max from events`);
    const legacy = await db.rows(`select conversation_id, turn_id, type, payload, created_at from planning_events order by seq`);

    const result = await migrateChatStore(db, quiet);
    assert.deepEqual(result, { planningMoved: 6, workstreamBackfilled: 6 });

    const moved = await db.rows(
      `select seq::int, chat_surface, chat_id, turn_id, type, payload, created_at, workstream_id, run_id
         from events where chat_surface <> 'workstream' order by seq`,
    );
    assert.equal(moved.length, legacy.length);
    moved.forEach((row, index) => {
      const source = legacy[index]!;
      assert.equal(row.seq, before!.max + index + 1, "seqs follow the existing log, in legacy order");
      assert.equal(row.chat_id, source.conversation_id);
      assert.equal(row.turn_id, source.turn_id);
      assert.deepEqual(row.payload, source.payload);
      assert.equal(new Date(row.created_at).toISOString(), new Date(source.created_at).toISOString());
      assert.equal(row.workstream_id, null, "planning rows never look like workstream rows");
      assert.equal(row.run_id, null);
      assert.equal(row.chat_surface, source.conversation_id === "bo1" ? "breakout" : "planning");
    });

    assert.equal((await db.one(`select to_regclass('planning_events')::text as t`))?.t, null);
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from planning_events_legacy`))?.n, 6);
    assert.ok(await db.one(`select 1 from schema_markers where id = $1`, [CHAT_STORE_PLANNING_MARKER]));

    const next = await db.one<{ seq: number }>(
      `insert into events (type, payload) values ('x', '{}') returning seq::int`,
    );
    assert.equal(next!.seq, before!.max + 7, "the serial continues after the moved rows");
  } finally {
    await db.close();
  }
});

test("workstream rows are backfilled with their workstream and run, and a re-run changes nothing", async () => {
  const db = await legacyDb();
  try {
    await migrateChatStore(db, quiet);
    const rows = await db.rows(`select workstream_id, run_id, chat_surface, chat_id, turn_id from events where workstream_id is not null`);
    assert.equal(rows.length, 6);
    for (const row of rows) {
      assert.equal(row.chat_surface, "workstream");
      assert.equal(row.chat_id, row.workstream_id);
      assert.equal(row.turn_id, row.run_id);
    }
    const first = await snapshot(db);
    assert.deepEqual(await migrateChatStore(db, quiet), { planningMoved: 0, workstreamBackfilled: 0 });
    assert.deepEqual(await snapshot(db), first);
  } finally {
    await db.close();
  }
});

test("an interrupted backfill resumes on the next boot and only then writes its marker", async () => {
  const db = await legacyDb();
  try {
    let ranges = 0;
    await assert.rejects(
      migrateChatStore(db, {
        ...quiet,
        range: 2,
        afterRange: () => {
          ranges += 1;
          if (ranges === 2) throw new Error("killed");
        },
      }),
      /killed/,
    );
    const partial = await db.one<{ done: number; pending: number }>(
      `select count(*) filter (where chat_surface = 'workstream')::int as done,
              count(*) filter (where chat_surface is null and workstream_id is not null)::int as pending from events`,
    );
    assert.ok(partial!.done > 0 && partial!.pending > 0, "the kill left a partial backfill");
    assert.equal(await db.one(`select 1 from schema_markers where id = $1`, [CHAT_STORE_BACKFILL_MARKER]), null);

    const resumed = await migrateChatStore(db, { ...quiet, range: 2 });
    assert.equal(resumed.workstreamBackfilled, partial!.pending);
    assert.equal(
      (await db.one<{ n: number }>(`select count(*)::int as n from events where chat_surface is null and workstream_id is not null`))?.n,
      0,
    );
    assert.ok(await db.one(`select 1 from schema_markers where id = $1`, [CHAT_STORE_BACKFILL_MARKER]));
  } finally {
    await db.close();
  }
});

test("a failed planning move rolls back completely and is retried on the next boot", async () => {
  const db = await legacyDb();
  try {
    // Simulate a crash inside the move transaction: the legacy rename collides.
    await db.exec(`create view planning_events_legacy as select 1`);
    await assert.rejects(migrateChatStore(db, quiet));
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from events where chat_surface in ('planning','breakout')`))?.n, 0);
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from planning_events`))?.n, 6);

    await db.exec(`drop view planning_events_legacy`);
    assert.equal((await migrateChatStore(db, quiet)).planningMoved, 6);
  } finally {
    await db.close();
  }
});

test("rows an older build wrote after a downgrade are moved on the next upgrade", async () => {
  const db = await legacyDb();
  try {
    await migrateChatStore(db, quiet);
    // An older build recreates planning_events (with a fresh serial) and writes to it.
    await db.exec(LEGACY_PLANNING_EVENTS.replace("create index planning_events_conversation", "create index planning_events_conversation_2"));
    await db.rows(`insert into planning_events (conversation_id, type, payload) values ('pm1', 'user.message', '{"text":"after downgrade"}')`);

    assert.equal((await migrateChatStore(db, quiet)).planningMoved, 1);
    assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from planning_events_legacy`))?.n, 7);
    assert.equal((await db.one(`select to_regclass('planning_events')::text as t`))?.t, null);
    const last = await db.one(`select chat_id, payload from events where chat_surface = 'planning' order by seq desc limit 1`);
    assert.deepEqual(last, { chat_id: "pm1", payload: { text: "after downgrade" } });
  } finally {
    await db.close();
  }
});

/* ------------------------------------------------------------------ */
/* EventStore chat API                                                 */
/* ------------------------------------------------------------------ */

async function storeFixture() {
  const db = await openMemoryDb();
  await db.exec(`
    insert into projects (id, name, slug) values ('p1', 'One', 'one');
    insert into workstreams (id, project_id, title, branch) values ('ws1', 'p1', 'Work', 'b1');
  `);
  const store = new EventStore(db);
  const messages: StreamMessage[] = [];
  store.bus.on("message", (msg: StreamMessage) => messages.push(msg));
  return { db, store, messages };
}

test("appendChat keeps other surfaces out of every workstream reader and streams them as kind chat", async () => {
  const { db, store, messages } = await storeFixture();
  try {
    await store.append("ws1", [{ type: "run.progress", payload: { runId: "run1", message: "working" } }]);
    const planning = await store.appendChat({ surface: "planning", id: "pm1" }, "t1", "agent.message", { text: "hi" });
    const design = await store.appendChat({ surface: "design", id: "rev1" }, "exec1", "tool.call", { name: "bash", output: "x".repeat(70_000) });

    assert.equal(planning.surface, "planning");
    assert.equal(planning.turnId, "t1");
    assert.ok((design.payload.output as string).length < 70_000, "payloads are bounded like workstream events");

    const row = await db.one(`select workstream_id, run_id, chat_surface, chat_id, turn_id from events where seq = $1`, [planning.seq]);
    assert.deepEqual(row, { workstream_id: null, run_id: null, chat_surface: "planning", chat_id: "pm1", turn_id: "t1" });

    const ws = await db.one(`select chat_surface, chat_id, turn_id from events where workstream_id = 'ws1'`);
    assert.deepEqual(ws, { chat_surface: "workstream", chat_id: "ws1", turn_id: "run1" }, "workstream appends set the chat columns");

    assert.deepEqual((await store.since(0)).map((event) => event.type), ["run.progress"]);
    assert.equal((await store.forWorkstream("ws1")).length, 1);

    const replay = await store.replaySince(0);
    assert.deepEqual(replay.map((msg) => msg.kind), ["event", "chat", "chat"]);
    assert.deepEqual(
      messages.filter((msg) => msg.kind === "event" || msg.kind === "chat").map((msg) => msg.kind),
      ["event", "chat", "chat"],
    );
    const live = messages.find((msg) => msg.kind === "chat");
    assert.deepEqual(live && { surface: live.surface, id: live.id, seq: live.seq }, { surface: "planning", id: "pm1", seq: planning.seq });
  } finally {
    await db.close();
  }
});

test("appendChat inside a transaction publishes nothing until the caller does", async () => {
  const { db, store, messages } = await storeFixture();
  try {
    await assert.rejects(
      db.tx(async (tx) => {
        await store.appendChat({ surface: "planning", id: "pm1" }, null, "user.message", { text: "lost" }, { db: tx });
        throw new Error("rollback");
      }),
    );
    assert.equal(messages.length, 0);
    assert.equal((await store.readChat({ surface: "planning", id: "pm1" })).events.length, 0);

    const stored = await db.tx((tx) => store.appendChat({ surface: "planning", id: "pm1" }, null, "user.message", { text: "kept" }, { db: tx }));
    assert.equal(messages.length, 0);
    store.publishChat([stored]);
    assert.equal(messages.length, 1);
  } finally {
    await db.close();
  }
});

test("appendChat for a workstream ref goes through append and its projection", async () => {
  const { db, store, messages } = await storeFixture();
  try {
    const stored = await store.appendChat({ surface: "workstream", id: "ws1" }, "run1", "run.failed", { error: "boom" });
    assert.equal(stored.turnId, "run1");
    assert.ok(messages.some((msg) => msg.kind === "event"));
    assert.ok(messages.some((msg) => msg.kind === "workstream"), "a projection-relevant event refreshes the workstream");
  } finally {
    await db.close();
  }
});

test("readChat pages backwards with before and forwards with after, within one chat", async () => {
  const { db, store } = await storeFixture();
  try {
    const ref = { surface: "breakout" as const, id: "bo1" };
    const seqs: number[] = [];
    for (let i = 0; i < 5; i += 1) {
      seqs.push((await store.appendChat(ref, "t", "user.message", { text: String(i) })).seq);
      await store.appendChat({ surface: "planning", id: "bo1" }, "t", "user.message", { text: "other surface, same id" });
    }

    const newest = await store.readChat(ref, { limit: 2 });
    assert.deepEqual(newest.events.map((event) => event.payload.text), ["3", "4"]);
    assert.equal(newest.hasMore, true);

    const older = await store.readChat(ref, { before: newest.events[0]!.seq, limit: 2 });
    assert.deepEqual(older.events.map((event) => event.payload.text), ["1", "2"]);

    const oldest = await store.readChat(ref, { before: older.events[0]!.seq, limit: 2 });
    assert.deepEqual(oldest.events.map((event) => event.payload.text), ["0"]);
    assert.equal(oldest.hasMore, false);

    const resumed = await store.readChat(ref, { after: seqs[1], limit: 2 });
    assert.deepEqual(resumed.events.map((event) => event.payload.text), ["2", "3"]);
    assert.equal(resumed.hasMore, true);
  } finally {
    await db.close();
  }
});
