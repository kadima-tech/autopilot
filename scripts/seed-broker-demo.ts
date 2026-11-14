/* Temporary demo seed for the Settings screenshot. Deleted before hand-off. */
import {
  createRecoveryKey,
  createVaultKey,
  encryptHarnessCredential,
  sealVaultKeyForRecipient,
  sealedBoxPublicKey,
  wrapVaultKeyForRecovery,
} from "@autopilot/contracts";
import { openDb } from "../apps/api/src/db";
import { saveBrokerAccount, saveBrokerVaultKey } from "../apps/api/src/domain/credential-broker";

const secret = process.env.AUTOPILOT_BROKER_SECRET_KEY!;
const vaultKey = await createVaultKey();
const recoveryKey = await createRecoveryKey();
const recovery = await wrapVaultKeyForRecovery(vaultKey, recoveryKey);
const publicKey = await sealedBoxPublicKey(secret);
const envelope = await sealVaultKeyForRecipient(vaultKey, publicKey);

const db = await openDb();
await db.exec(`
  delete from broker_refresh_attempts;
  delete from broker_refresh_leases;
  delete from broker_accounts;
  delete from broker_vault_keys;
  delete from credential_vaults;
  delete from settings_audit;
`);
await db.rows(
  `insert into credential_vaults (id, recovery_wrap) values ('vault_install', $1::jsonb)`,
  [JSON.stringify(recovery)],
);
await saveBrokerVaultKey(db, { envelope, fingerprint: "demo-broker" });
const ciphertext = await encryptHarnessCredential(vaultKey, "demo-refresh-token-not-real");
await saveBrokerAccount(db, {
  harnessId: "codex",
  displayName: "Personal",
  accountId: "acct_demo",
  planType: "plus",
  ciphertext,
});
await db.rows(
  `update broker_accounts set status = 'needs_reconnect', status_reason = 'refresh_token_reused', updated_at = now() where account_id = 'acct_demo'`,
);
await db.exec(`
  insert into projects (id, name, slug, configuration)
    values ('p_demo','Demo project','demo-project','{"billingMode":"subscription","allowedHarnesses":["codex"],"defaultHarness":"codex"}'::jsonb)
    on conflict (id) do update set configuration = excluded.configuration, name = excluded.name;
  insert into repos (id, project_id, name, mirror_path, remote_url)
    values ('repo_demo','p_demo','demo','/tmp/demo-repo','https://example.invalid/demo.git')
    on conflict (id) do nothing;
  insert into project_tasks (id, project_id, title, status, sort_order)
    values ('pt_demo','p_demo','Ship subscription runs','in_progress',0)
    on conflict (id) do nothing;
  insert into workstreams (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch)
    values ('ws_demo','p_demo','pt_demo','repo_demo','Ship subscription runs','Prove the broker','running','agent/broker','main')
    on conflict (id) do nothing;
  insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
    values ('task_demo','ws_demo','Ship subscription runs','Prove the broker','low','running',false)
    on conflict (id) do nothing;
  insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, billing_mode, billing_label, billing_source)
    values ('run_demo','task_demo','ws_demo',1,'failed','codex','codex/default','subscription','Subscription usage (unverified)','project')
    on conflict (id) do update set billing_mode = excluded.billing_mode, billing_label = excluded.billing_label;
`);
await db.close();
console.log("seeded");
