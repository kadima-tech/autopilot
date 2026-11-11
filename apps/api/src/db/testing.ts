import { PGlite } from "@electric-sql/pglite";
import { attachHelpers, bootSchema, type Db } from "./index";

/** A fresh in-memory database with the production schema, for tests. */
export async function openMemoryDb(): Promise<Db> {
  const client = new PGlite();
  await client.waitReady;

  const rows = async <T>(sql: string, params: unknown[] = []) =>
    (await client.query<T>(sql, params as any[])).rows;
  const exec = async (sql: string) => {
    await client.exec(sql);
  };

  const db: Db = attachHelpers({
    rows,
    exec,
    tx: async <T>(fn: (inner: Db) => Promise<T>) => {
      await client.exec("BEGIN");
      const inner: Db = attachHelpers({ rows, exec, tx: (f) => f(inner), close: async () => {} });
      try {
        const result = await fn(inner);
        await client.exec("COMMIT");
        return result;
      } catch (err) {
        await client.exec("ROLLBACK");
        throw err;
      }
    },
    close: () => client.close(),
  });
  await bootSchema(db);
  return db;
}
