import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../../db/testing";
import { claimTurn, noteWaiting } from "./turn-store";

test("a queued turn's waiting reason is announced once per change and cleared when it starts", async () => {
  const db = await openMemoryDb();
  await db.rows(`insert into chat_turns (id, surface, chat_id, adapter) values ('turn_1','supervisor','hop','claude')`);
  let announced = 0;
  const note = (reason: string) => noteWaiting(db, "turn_1", reason, async () => void announced++);
  const waiting = async () => (await db.one<{ waiting: string | null }>(`select waiting from chat_turns_all where id = 'turn_1'`))?.waiting;

  await note("No computer can open this account's credential.");
  await note("No computer can open this account's credential.");
  assert.equal(announced, 1, "the dispatcher asks on every pass; the same answer is not news");
  assert.equal(await waiting(), "No computer can open this account's credential.");

  await note("Another reason.");
  assert.equal(announced, 2);

  assert.ok(await claimTurn(db, "turn_1", "rt", "lease_1"));
  assert.equal(await waiting(), null);
  // A turn that has started is not waiting, whatever a late dispatcher pass says.
  await note("Too late.");
  assert.equal(announced, 2);
  assert.equal(await waiting(), null);
  await db.close();
});
