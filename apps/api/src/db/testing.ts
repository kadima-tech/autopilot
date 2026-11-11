import { PGlite } from "@electric-sql/pglite";
import { attachHelpers, bootDatabase, type Db } from "./index";

/** A Db over an existing PGlite client, without booting the schema. */
export function wrapPglite(client: PGlite): Db {
  const rows = async <T>(sql: string, params: unknown[] = []) =>
    (await client.query<T>(sql, params as any[])).rows;
  const exec = async (sql: string) => {
    await client.exec(sql);
  };

  return attachHelpers({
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
}

/** A fresh in-memory database with the production schema, for tests. */
export async function openMemoryDb(): Promise<Db> {
  const client = new PGlite();
  await client.waitReady;
  const db = wrapPglite(client);
  await bootDatabase(db);
  return db;
}
