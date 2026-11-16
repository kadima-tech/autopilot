import { after } from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { HARNESS_DEFINITIONS } from "@autopilot/contracts";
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

/** The id of the configured account `seedAccounts` gives a harness. */
export const seededAccount = (harnessId: string) => `acct_${harnessId}`;

/**
 * Make an existing profile a configured account: connect a subscription to
 * it, which needs no vault wrap on a runtime, so a lease is granted without
 * one. It is billed as credits, so no subscription token is minted for a
 * harness the broker does not serve.
 */
export async function configureAccount(db: Db, profileId: string, harnessId: string): Promise<void> {
  await db.rows(`insert into credential_vaults (id, recovery_wrap) values ('vault_install','{}'::jsonb) on conflict (id) do nothing`);
  await db.rows(`update harness_profiles set settings = settings || '{"billing":"credits"}'::jsonb where id = $1`, [profileId]);
  await db.rows(
    `insert into broker_accounts (id, harness_id, account_id, vault_id, token_endpoint, client_id, profile_id)
     values ($1,$2,$1,'vault_install','https://vendor.test/token','client',$3) on conflict do nothing`,
    [`broker_${profileId}`, harnessId, profileId],
  );
}

/**
 * Give every driven harness one configured account, so a fixture's runtimes
 * have something to run on: a run needs a configured account, and a bare
 * runtime has none. Returns `db`.
 */
export async function seedAccounts(db: Db): Promise<Db> {
  for (const { id, adapter } of HARNESS_DEFINITIONS) {
    if (!adapter) continue;
    await db.rows(`insert into harness_profiles (id, harness_id, name) values ($1,$2,'Seeded account') on conflict do nothing`, [
      seededAccount(id),
      id,
    ]);
    await configureAccount(db, seededAccount(id), id);
  }
  return db;
}

/**
 * What `seedAccounts` would have stored, for a test that fakes the database:
 * the rows for an account query, or null when `sql` is not one.
 */
export function seededAccountRows(sql: string): unknown[] | null {
  const harnesses = HARNESS_DEFINITIONS.filter((definition) => definition.adapter).map((definition) => definition.id);
  if (sql.includes("from harness_profiles")) {
    return harnesses.map((id) => ({ id: seededAccount(id), harness_id: id, name: "Seeded account" }));
  }
  if (sql.includes("from broker_accounts")) {
    return harnesses.map((id) => ({ id: `broker_${seededAccount(id)}`, harness_id: id, profile_id: seededAccount(id), status: "active" }));
  }
  return null;
}
