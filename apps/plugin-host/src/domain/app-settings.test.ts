import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../db";
import { DEFAULT_APP_SETTINGS, loadAppSettings } from "./app-settings";

function fakeDb(rows: Array<{ key: string; value: unknown }>): Db {
  return {
    rows: async () => rows,
    one: async () => null,
    exec: async () => {},
    tx: async <T>(fn: (db: Db) => Promise<T>) => fn(fakeDb(rows)),
    close: async () => {},
  } as unknown as Db;
}

test("autoUpdate defaults to on", async () => {
  assert.equal(DEFAULT_APP_SETTINGS.autoUpdate, true);
  assert.deepEqual(await loadAppSettings(fakeDb([])), { autoUpdate: true });
});

test("autoUpdate reads the persisted boolean", async () => {
  assert.deepEqual(await loadAppSettings(fakeDb([{ key: "autoUpdate", value: false }])), {
    autoUpdate: false,
  });
});
