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
  inner.tx = async <T>(fn: (tx: Db) => Promise<T>) => fn(inner);
  const db = inner;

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
  inner.tx = async <T>(fn: (tx: Db) => Promise<T>) => fn(inner);
  const db = inner;

  const store = new EventStore(db);
  const stored = await store.append("ws_live", [
    { type: "user.message", payload: { text: "Continue", attachments: [] } },
  ]);

  assert.equal(inserts[0]?.[5], null);
  assert.equal(stored[0]?.createdAt, "2026-11-08T12:00:00.000Z");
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
  inner.tx = async <T>(fn: (tx: Db) => Promise<T>) => fn(inner);
  const db = inner;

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
