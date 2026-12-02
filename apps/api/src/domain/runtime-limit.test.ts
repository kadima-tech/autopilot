import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import { listRuntimeViews } from "./views";

test("a computer's limit reads what is set in the app, then its worker, then the default", async () => {
  const db = await openMemoryDb();
  await db.rows(
    `insert into runtimes (id, name, token, status, capabilities) values
       ('rt_plain','Plain','t','online','{}'::jsonb),
       ('rt_asks','Asks','t','online','{"maxConcurrent":2}'::jsonb)`,
  );
  // Set as the Rust server's limit route stores it (apps/server/src/domain/runtimes.rs).
  const setLimit = (id: string, limit: number | null) => db.rows(`update runtimes set max_concurrent = $2 where id = $1`, [id, limit]);
  const limits = async () =>
    Object.fromEntries((await listRuntimeViews(db)).map((runtime) => [runtime.id, [runtime.maxConcurrent, runtime.maxConcurrentSetting]]));
  assert.deepEqual(await limits(), { rt_plain: [4, null], rt_asks: [2, null] });

  await setLimit("rt_asks", 12);
  assert.deepEqual(await limits(), { rt_plain: [4, null], rt_asks: [12, 12] });

  await setLimit("rt_asks", null);
  assert.deepEqual((await limits()).rt_asks, [2, null]);
  await db.close();
});
