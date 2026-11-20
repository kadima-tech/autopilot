/*
 * Demo accounts: one configured account per driven harness, so a stack
 * without real sign-ins still offers every harness in pickers and can lease
 * runs. Tests use it for their fixtures; a preview stack
 * (`pnpm preview`, `AUTOPILOT_DEMO_ACCOUNTS=1`) uses it for screenshots.
 * The broker accounts point at a test vendor and never mint a real token.
 */
import { HARNESS_DEFINITIONS } from "@autopilot/contracts";
import type { Db } from "./index";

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
