import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { setRuntimeLimit } from "./runtime-identity";
import { listRuntimeViews } from "./views";

test("a computer's limit follows what is set in the app, then its worker, then the default", async () => {
  const db = await openMemoryDb();
  await db.rows(
    `insert into runtimes (id, name, token, status, capabilities) values
       ('rt_plain','Plain','t','online','{}'::jsonb),
       ('rt_asks','Asks','t','online','{"maxConcurrent":2}'::jsonb)`,
  );
  const limits = async () =>
    Object.fromEntries((await listRuntimeViews(db)).map((runtime) => [runtime.id, [runtime.maxConcurrent, runtime.maxConcurrentSetting]]));
  assert.deepEqual(await limits(), { rt_plain: [4, null], rt_asks: [2, null] });

  assert.equal(await setRuntimeLimit(db, "rt_asks", 12), true);
  assert.deepEqual(await limits(), { rt_plain: [4, null], rt_asks: [12, 12] });

  assert.equal(await setRuntimeLimit(db, "rt_asks", null), true);
  assert.deepEqual((await limits()).rt_asks, [2, null]);
  assert.equal(await setRuntimeLimit(db, "rt_gone", 3), false);
  await db.close();
});
