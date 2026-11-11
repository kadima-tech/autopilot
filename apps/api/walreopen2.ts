import { PGlite } from "@electric-sql/pglite";
try {
  const db = new PGlite("/tmp/waltest-pg2");
  await db.waitReady;
  const r = await db.query(`select count(*)::int as n from t`);
  console.log("reopened ok, rows:", r.rows[0]);
  await db.close();
} catch (e) { console.log("REOPEN FAILED:", (e as Error).message.slice(0, 140)); }
