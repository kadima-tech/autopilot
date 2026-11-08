import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../db";
import { DEFAULT_APP_SETTINGS, loadAppSettings, resolveUpdateAction } from "./app-settings";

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

test("autoUpdate on + idle applies the update", () => {
  assert.deepEqual(resolveUpdateAction({ autoUpdate: true, behind: true, activeRuns: 0 }), {
    action: "apply",
    waitingForRun: false,
  });
});

test("autoUpdate on + active waits for the run to finish", () => {
  assert.deepEqual(resolveUpdateAction({ autoUpdate: true, behind: true, activeRuns: 2 }), {
    action: "wait",
    waitingForRun: true,
  });
});

test("autoUpdate off + idle keeps the manual button", () => {
  assert.deepEqual(resolveUpdateAction({ autoUpdate: false, behind: true, activeRuns: 0 }), {
    action: "manual",
    waitingForRun: false,
  });
});

test("autoUpdate off + active does nothing automatic", () => {
  assert.deepEqual(resolveUpdateAction({ autoUpdate: false, behind: true, activeRuns: 1 }), {
    action: "manual",
    waitingForRun: false,
  });
});

test("no update available is a no-op either way", () => {
  assert.deepEqual(resolveUpdateAction({ autoUpdate: true, behind: false, activeRuns: 0 }), {
    action: "none",
    waitingForRun: false,
  });
  assert.deepEqual(resolveUpdateAction({ autoUpdate: false, behind: false, activeRuns: 3 }), {
    action: "none",
    waitingForRun: false,
  });
});
