import { PGlite } from "@electric-sql/pglite";
const db = new PGlite("/tmp/waltest-pg2");
await db.waitReady;
await db.exec(`create table if not exists t (id int primary key, body text)`);
await db.query(`insert into t select g, repeat('x', 4000) from generate_series(1, 40000) g`);
console.log("wrote 40000 rows (~160MB)");
process.exit(0);
