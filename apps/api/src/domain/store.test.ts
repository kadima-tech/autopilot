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
