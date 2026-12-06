import assert from "node:assert/strict";
import test from "node:test";
import type { Db } from "../db";
import { activeRunRefusal, countActiveRuns } from "./app-update";

test("updates are refused while runs are active, with the stack updater's wording", () => {
  assert.equal(activeRunRefusal(0), null);
  assert.equal(
    activeRunRefusal(2),
    "A run is active (2 queued, leased, or running). Wait for it to finish or cancel it before updating.",
  );
});

test("active runs are chat turns that are queued, leased, running or recovering", async () => {
  const seen: string[] = [];
  const db = {
    one: async (sql: string) => {
      seen.push(sql);
      return { n: 3 };
    },
  } as unknown as Db;
  assert.equal(await countActiveRuns(db), 3);
  assert.match(seen[0] ?? "", /from chat_turns_all where status in \('queued','leased','running','recovering'\)/);
  assert.equal(await countActiveRuns({ one: async () => null } as unknown as Db), 0);
});
