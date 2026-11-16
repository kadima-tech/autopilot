import { after } from "node:test";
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

/**
 * The booted schema, migrated once per test process and kept as a data-dir
 * snapshot. Booting runs the whole schema and every migration, which costs
 * over a second per database (several on CI); restoring the snapshot costs a
 * tenth of that and yields the identical database.
 */
let template: Promise<Blob | File> | null = null;

function bootedTemplate(): Promise<Blob | File> {
  template ??= (async () => {
    const client = new PGlite();
    await client.waitReady;
    await bootDatabase(wrapPglite(client));
    const dump = await client.dumpDataDir("none");
    await client.close();
    return dump;
  })();
  return template;
}

/** Databases this process opened; a restored PGlite keeps the process alive until closed. */
const opened = new Set<PGlite>();

// Many tests never close their database. Close what is left once the file's
// tests are done, so the test process can exit.
after(async () => {
  await Promise.all([...opened].map((client) => (client.closed ? undefined : client.close().catch(() => undefined))));
  opened.clear();
});

/** A fresh in-memory database with the production schema, for tests. */
export async function openMemoryDb(): Promise<Db> {
  const client = new PGlite({ loadDataDir: await bootedTemplate() });
  await client.waitReady;
  opened.add(client);
  return wrapPglite(client);
}
