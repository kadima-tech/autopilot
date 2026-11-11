import { PGlite } from "@electric-sql/pglite";
const dir = "/tmp/waltest-pg";
const db = new PGlite(dir);
await db.waitReady;
await db.exec(`create table if not exists t (id int primary key, body text)`);
const body = "x".repeat(4000);
for (let i = 0; i < 4000; i++) {
  await db.query(`insert into t (id, body) values ($1,$2)`, [i, body]);
}
console.log("wrote 4000 rows");
// Simulate a kill: exit without closing, leaving WAL to replay.
process.exit(0);
