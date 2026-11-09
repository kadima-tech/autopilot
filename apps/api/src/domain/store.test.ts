import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../db";
import { EventStore } from "./store";

test("append preserves a historical timestamp for imported events", async () => {
  const inserts: unknown[][] = [];
  const inner = {
    rows: async () => [],
    one: async (_sql: string, params: unknown[] = []) => {
      inserts.push(params);
      return { seq: 1, created_at: params[5] ?? "2026-11-08T12:00:00.000Z" };
    },
    exec: async () => {},
    close: async () => {},
  } as unknown as Db;
  const db = {
    ...inner,
    tx: async (fn: (tx: Db) => Promise<unknown>) => fn(inner),
  } as Db;

  const store = new EventStore(db);
  const stored = await store.append(
    "ws_imported",
    [
      {
        type: "user.message",
        payload: { text: "Fix the bug", attachments: [] },
        createdAt: "2026-07-19T12:12:51.780Z",
      },
    ],
    "system:conductor",
  );

  // The insert carries the source timestamp instead of stamping "now".
  assert.equal(inserts[0]?.[5], "2026-07-19T12:12:51.780Z");
  assert.equal(stored[0]?.createdAt, "2026-07-19T12:12:51.780Z");
  assert.equal(stored[0]?.runId, null);
});

test("append leaves live events on the database clock", async () => {
  const inserts: unknown[][] = [];
  const inner = {
    rows: async () => [],
    one: async (_sql: string, params: unknown[] = []) => {
      inserts.push(params);
      return { seq: 2, created_at: "2026-11-08T12:00:00.000Z" };
    },
    exec: async () => {},
    close: async () => {},
  } as unknown as Db;
  const db = {
    ...inner,
    tx: async (fn: (tx: Db) => Promise<unknown>) => fn(inner),
  } as Db;

  const store = new EventStore(db);
  const stored = await store.append("ws_live", [
    { type: "user.message", payload: { text: "Continue", attachments: [] } },
  ]);

  assert.equal(inserts[0]?.[5], null);
  assert.equal(stored[0]?.createdAt, "2026-11-08T12:00:00.000Z");
});

function eventRow(seq: number) {
  return {
    seq,
    workstream_id: "ws_a",
    run_id: "run_1",
    type: "run.progress",
    payload: { step: seq },
    actor_id: "worker",
    created_at: `2026-11-08T12:00:0${seq}.000Z`,
  };
}

function pageStore(rows: ReturnType<typeof eventRow>[]) {
  const calls: Array<{ sql: string; params?: unknown[] }> = [];
  const db = {
    rows: async (sql: string, params?: unknown[]) => {
      calls.push({ sql, params });
      return rows;
    },
    one: async () => null,
    exec: async () => {},
    tx: async () => {},
    close: async () => {},
  } as unknown as Db;
  return { store: new EventStore(db), calls };
}

test("workstream pages start at the newest events, not the oldest", async () => {
  // The query asks for one extra row to learn whether older history remains.
  const { store, calls } = pageStore([eventRow(6), eventRow(5), eventRow(4)]);

  const page = await store.forWorkstreamPage("ws_a", { limit: 2 });

  assert.deepEqual(page.events.map((event) => event.seq), [5, 6]);
  assert.equal(page.hasMore, true);
  assert.match(calls[0]!.sql, /order by seq desc/);
  assert.deepEqual(calls[0]!.params, ["ws_a", 3]);
});

test("paging before the oldest loaded event returns the previous page", async () => {
  const { store, calls } = pageStore([eventRow(4), eventRow(3)]);

  const page = await store.forWorkstreamPage("ws_a", { before: 5, limit: 2 });

  assert.deepEqual(page.events.map((event) => event.seq), [3, 4]);
  assert.equal(page.hasMore, false);
  assert.match(calls[0]!.sql, /seq < \$2/);
  assert.deepEqual(calls[0]!.params, ["ws_a", 5, 3]);
});

test("workstream pages report when the start of the history has been reached", async () => {
  const { store } = pageStore([eventRow(2), eventRow(1)]);

  const page = await store.forWorkstreamPage("ws_a", { before: 3, limit: 2 });

  assert.equal(page.hasMore, false);
  assert.deepEqual(page.events.map((event) => event.seq), [1, 2]);
});

test("append bounds an oversized tool result before it reaches the database", async () => {
  const inserts: unknown[][] = [];
  const inner = {
    rows: async () => [],
    one: async (_sql: string, params: unknown[] = []) => {
      inserts.push(params);
      return { seq: 1, created_at: "2026-11-08T12:00:00.000Z" };
    },
    exec: async () => {},
    close: async () => {},
  } as unknown as Db;
  const db = {
    ...inner,
    tx: async (fn: (tx: Db) => Promise<unknown>) => fn(inner),
  } as Db;

  const huge = "x".repeat(500_000);
  const store = new EventStore(db);
  const stored = await store.append("ws_big", [
    {
      type: "tool.call",
      payload: {
        runId: "run_1",
        name: "bash",
        args: { command: "cat huge.log", content: huge },
        ok: true,
        output: huge,
      },
    },
  ]);

  const payload = stored[0]!.payload as { output: string; args: unknown };
  assert.ok(payload.output.length < 100_000, "tool output is bounded");
  assert.match(payload.output, /characters truncated/);
  assert.ok(JSON.stringify(payload.args).length < 100_000, "tool arguments are bounded");

  const inserted = JSON.stringify(inserts[0]?.[3]);
  assert.ok(inserted.length < 150_000, "the row written to the database is bounded");
});

test("history pages bound oversized payloads from older databases", async () => {
  const huge = "y".repeat(500_000);
  const row = {
    seq: 1,
    workstream_id: "ws_a",
    run_id: "run_1",
    type: "tool.call",
    payload: { runId: "run_1", name: "bash", args: {}, ok: true, output: huge },
    actor_id: "worker",
    created_at: "2026-11-08T12:00:00.000Z",
  };
  const db = {
    rows: async () => [row],
    one: async () => null,
    exec: async () => {},
    tx: async () => {},
    close: async () => {},
  } as unknown as Db;

  const page = await new EventStore(db).forWorkstreamPage("ws_a", { limit: 10 });
  const output = (page.events[0]!.payload as { output: string }).output;
  assert.ok(output.length < 100_000);
  assert.match(output, /characters truncated/);
});
