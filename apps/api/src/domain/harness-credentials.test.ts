import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import test from "node:test";
import {
  createRecoveryKey,
  createVaultKey,
  encryptHarnessCredential,
  isRecoveryWrap,
  restoreVaultKey,
  runtimeFingerprint,
  sealVaultKeyForRecipient,
  wrapVaultKeyForRecovery,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import {
  credentialHasCapacity,
  credentialProbesForRuntime,
  credentialSummaries,
  getVault,
  leaseCredentialFor,
  rewrapVault,
  saveCredential,
  saveVault,
  vaultEnvelopeForRuntime,
} from "./harness-credentials";
import { importProfile, listProfiles } from "./harness-profiles";

interface Recipient {
  publicKey: string;
  fingerprint: string;
  secretKey: string;
}

function recipient(): Recipient {
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  const spki = publicKey.export({ type: "spki", format: "der" });
  const raw = spki.subarray(spki.length - 32).toString("base64url");
  const wire = `x25519:${raw}`;
  const jwk = privateKey.export({ format: "jwk" }) as { d?: string };
  if (!jwk.d) throw new Error("no private key");
  return { publicKey: wire, fingerprint: runtimeFingerprint(wire)!, secretKey: jwk.d };
}

async function seed(db: Db, options: { approval?: string; withKey?: boolean } = {}): Promise<Recipient> {
  const key = recipient();
  await db.rows(
    `insert into runtimes (id, name, host, os, arch, token, status, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ($1,$2,$3,$4,$5,$6,'online',$7,$8,$9,false)`,
    [
      "rt_test",
      "Test runtime",
      "host",
      "darwin",
      "arm64",
      "token",
      options.withKey === false ? null : key.publicKey,
      options.withKey === false ? null : key.fingerprint,
      options.approval ?? "approved",
    ],
  );
  return key;
}

async function seedProfile(db: Db, harnessId = "claude", id = "prof_test"): Promise<void> {
  await db.rows(
    `insert into harness_profiles (id, harness_id, name, config, settings)
     values ($1,$2,$3,'{"files":{}}'::jsonb,'{}'::jsonb)`,
    [id, harnessId, `Profile ${id}`],
  );
}

async function vaultFor(key: Recipient, vaultKey: string) {
  const envelope = await sealVaultKeyForRecipient(vaultKey, key.publicKey);
  return { kind: "runtime" as const, id: "rt_test", fingerprint: key.fingerprint, envelope };
}

test("the vault stores only ciphertext and only approved runtime recipients", async () => {
  const db = await openMemoryDb();
  const key = await seed(db);
  const vaultKey = await createVaultKey();
  const recoveryKey = await createRecoveryKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, recoveryKey);

  const saved = await saveVault(db, { recoveryWrap, recipients: [await vaultFor(key, vaultKey)] });
  assert.equal(saved.ok, true);
  if (!saved.ok) return;
  assert.equal(saved.vault.id, "vault_install");
  assert.equal(saved.vault.recipients.length, 1);
  assert.equal(saved.vault.recipients[0]?.fingerprint, key.fingerprint);
  assert.equal(JSON.stringify(saved.vault).includes(vaultKey), false);

  const row = await db.one<any>(`select recovery_wrap::text as text from credential_vaults`);
  assert.equal(isRecoveryWrap(JSON.parse(row.text)), true);
  assert.equal(row.text.includes(vaultKey), false);

  const unapproved = await openMemoryDb();
  const pendingKey = await seed(unapproved, { approval: "pending" });
  const refused = await saveVault(unapproved, {
    recoveryWrap,
    recipients: [await vaultFor(pendingKey, vaultKey)],
  });
  assert.equal(refused.ok, false);
  if (!refused.ok) assert.match(refused.error, /not an approved runtime/);

  const mismatched = await saveVault(db, {
    recoveryWrap,
    recipients: [
      {
        ...(await vaultFor(key, vaultKey)),
        fingerprint: "rtfp-0000-0000-0000-0000-0000",
      },
    ],
  });
  assert.equal(mismatched.ok, false);
  if (!mismatched.ok) assert.match(mismatched.error, /does not match/);

  await db.close();
  await unapproved.close();
});

test("a credential is attached as an AEAD envelope and never appears in a row or view", async () => {
  const db = await openMemoryDb();
  const key = await seed(db);
  await seedProfile(db);
  const vaultKey = await createVaultKey();
  const recoveryKey = await createRecoveryKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, recoveryKey);
  assert.equal((await saveVault(db, { recoveryWrap, recipients: [await vaultFor(key, vaultKey)] })).ok, true);

  const plaintext = "sk-ant-oat01-this-must-never-be-stored";
  const ciphertext = await encryptHarnessCredential(vaultKey, plaintext);
  const saved = await saveCredential(db, {
    profileId: "prof_test",
    kind: "claude_code_oauth_token",
    ciphertext,
  });
  assert.equal(saved.ok, true);
  if (!saved.ok) return;
  assert.equal(saved.credential.envVar, "CLAUDE_CODE_OAUTH_TOKEN");

  const raw = await db.one<any>(`select ciphertext::text as text from harness_credentials`);
  assert.equal(raw.text.includes(plaintext), false);
  assert.equal(raw.text.includes(vaultKey), false);

  const profiles = await listProfiles(db);
  assert.deepEqual(profiles[0]?.credentials, [
    {
      kind: "claude_code_oauth_token",
      envVar: "CLAUDE_CODE_OAUTH_TOKEN",
      createdAt: saved.credential.createdAt,
    },
  ]);
  assert.equal(JSON.stringify(profiles).includes(plaintext), false);
  assert.equal(JSON.stringify(profiles).includes(ciphertext.ciphertext), false);

  const summaries = await credentialSummaries(db);
  assert.equal(summaries.get("prof_test")?.length, 1);
  await db.close();
});

test("a missing approved-runtime wrap, wrong profile or malformed envelope is refused", async () => {
  const db = await openMemoryDb();
  const key = await seed(db);
  await seedProfile(db, "claude");
  await seedProfile(db, "codex", "prof_codex");
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  assert.equal((await saveVault(db, { recoveryWrap, recipients: [await vaultFor(key, vaultKey)] })).ok, true);
  const ciphertext = await encryptHarnessCredential(vaultKey, "sk-ant-oat01-value");

  const wrongHarness = await saveCredential(db, {
    profileId: "prof_codex",
    kind: "claude_code_oauth_token",
    ciphertext,
  });
  assert.equal(wrongHarness.ok, false);
  if (!wrongHarness.ok) assert.match(wrongHarness.error, /belongs to claude/);

  const malformed = await saveCredential(db, {
    profileId: "prof_test",
    kind: "claude_code_oauth_token",
    ciphertext: { ...ciphertext, ciphertext: "not base64url" },
  });
  assert.equal(malformed.ok, false);
  if (!malformed.ok) assert.match(malformed.error, /ciphertext envelope/);

  // A second approved runtime appears after the vault was saved: storing the
  // credential now would leave that runtime unable to unseal it.
  const extra = recipient();
  await db.rows(
    `insert into runtimes (id, name, token, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ($1,$2,$3,$4,$5,'approved',false)`,
    ["rt_extra", "Extra", "token2", extra.publicKey, extra.fingerprint],
  );
  const missing = await saveCredential(db, {
    profileId: "prof_test",
    kind: "claude_code_oauth_token",
    ciphertext,
  });
  assert.equal(missing.ok, false);
  if (!missing.ok) assert.match(missing.error, /not wrapped for approved runtime rt_extra/);
  await db.close();
});

test("a recovery key restores the vault and supplies fresh runtime wraps", async () => {
  const db = await openMemoryDb();
  const key = await seed(db);
  await seedProfile(db);
  const vaultKey = await createVaultKey();
  const recoveryKey = await createRecoveryKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, recoveryKey);
  assert.equal((await saveVault(db, { recoveryWrap, recipients: [await vaultFor(key, vaultKey)] })).ok, true);

  const stored = await getVault(db);
  assert.ok(stored);
  if (!stored) return;
  assert.equal(await restoreVaultKey(stored.recoveryWrap, recoveryKey), vaultKey);
  assert.equal(JSON.stringify(stored).includes(vaultKey), false);

  const wrapped = await vaultFor(key, vaultKey);
  const rewrapped = await rewrapVault(db, { recipients: [wrapped] });
  assert.equal(rewrapped.ok, true);
  if (rewrapped.ok) assert.equal(rewrapped.vault.recipients.length, 1);

  const unknown = await rewrapVault(db, {
    recipients: [{ ...wrapped, id: "rt_missing" }],
  });
  assert.equal(unknown.ok, false);
  if (!unknown.ok) assert.match(unknown.error, /unknown runtime/);
  await db.close();
});

test("importing a Claude keychain file or a Codex auth.json points at the headless token", async () => {
  const { mkdtemp, writeFile, rm } = await import("node:fs/promises");
  const os = await import("node:os");
  const path = await import("node:path");
  const db = await openMemoryDb();
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-credential-import-"));
  try {
    const claude = path.join(dir, ".credentials.json");
    const codex = path.join(dir, "auth.json");
    await writeFile(claude, '{"claudeAiOauth":{"refreshToken":"x"}}', "utf8");
    await writeFile(codex, '{"tokens":{"access_token":"x"}}', "utf8");
    for (const file of [claude, codex]) {
      const result = await importProfile(db, { harnessId: file === codex ? "codex" : "claude", sourcePath: file });
      assert.equal(result.ok, false);
      assert.match(result.error ?? "", /refresh tokens/);
      assert.match(result.error ?? "", /CLAUDE_CODE_OAUTH_TOKEN/);
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
    await db.close();
  }
});

test("an approved runtime receives only the sealed vault key and encrypted credentials", async () => {
  const db = await openMemoryDb();
  const key = await seed(db);
  await seedProfile(db);
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  const envelope = await sealVaultKeyForRecipient(vaultKey, key.publicKey);
  assert.equal(
    (await saveVault(db, {
      recoveryWrap,
      recipients: [{ kind: "runtime", id: "rt_test", fingerprint: key.fingerprint, envelope }],
    })).ok,
    true,
  );
  const plaintext = "sk-ant-oat01-delivery-secret";
  const ciphertext = await encryptHarnessCredential(vaultKey, plaintext);
  assert.equal(
    (await saveCredential(db, { profileId: "prof_test", kind: "claude_code_oauth_token", ciphertext })).ok,
    true,
  );

  assert.deepEqual(await vaultEnvelopeForRuntime(db, "rt_test", key.fingerprint), envelope);
  assert.equal(await vaultEnvelopeForRuntime(db, "rt_test", "rtfp-0000-0000-0000-0000-0000"), null);

  const probes = await credentialProbesForRuntime(db, "rt_test", key.fingerprint);
  assert.equal(probes.length, 1);
  assert.equal(probes[0]?.profileId, "prof_test");
  assert.equal(probes[0]?.envVar, "CLAUDE_CODE_OAUTH_TOKEN");
  assert.deepEqual(probes[0]?.ciphertext, ciphertext);
  assert.equal(JSON.stringify(probes).includes(plaintext), false);
  assert.equal(JSON.stringify(probes).includes(vaultKey), false);

  const delivered = await leaseCredentialFor(db, "rt_test", "prof_test");
  assert.equal(delivered.ok, true);
  if (!delivered.ok) return;
  assert.equal(delivered.credential?.envVar, "CLAUDE_CODE_OAUTH_TOKEN");
  assert.deepEqual(delivered.credential?.ciphertext, ciphertext);
  assert.equal(JSON.stringify(delivered).includes(plaintext), false);

  await db.close();
});

test("a runtime without a matching wrap is refused a credential lease", async () => {
  const db = await openMemoryDb();
  const key = await seed(db);
  await seedProfile(db);
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  assert.equal(
    (await saveVault(db, {
      recoveryWrap,
      recipients: [{ kind: "runtime", id: "rt_test", fingerprint: key.fingerprint, envelope: await sealVaultKeyForRecipient(vaultKey, key.publicKey) }],
    })).ok,
    true,
  );
  const ciphertext = await encryptHarnessCredential(vaultKey, "sk-ant-oat01-value");
  assert.equal((await saveCredential(db, { profileId: "prof_test", kind: "claude_code_oauth_token", ciphertext })).ok, true);

  // Another approved runtime has a key but no wrap for this vault.
  const other = recipient();
  await db.rows(
    `insert into runtimes (id, name, token, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ('rt_other','Other','token2',$1,$2,'approved',false)`,
    [other.publicKey, other.fingerprint],
  );
  const refused = await leaseCredentialFor(db, "rt_other", "prof_test");
  assert.equal(refused.ok, false);
  if (!refused.ok) assert.match(refused.error, /not wrapped for runtime rt_other/);
  assert.deepEqual(await credentialProbesForRuntime(db, "rt_other", other.fingerprint), []);
  await db.close();
});

test("one credential has one shared in-flight slot across runtimes", async () => {
  const db = await openMemoryDb();
  await seedProfile(db);
  await db.rows(`insert into credential_vaults (id, recovery_wrap) values ('vault_test','{}'::jsonb)`);
  await db.rows(
    `insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext)
     values ('cred_test','prof_test','claude','claude_code_oauth_token','vault_test','{}'::jsonb)`,
  );
  await db.rows(`insert into projects (id, name, slug) values ('proj_cred','Cred','cred')`);
  await db.rows(`insert into workstreams (id, project_id, title, branch) values ('ws1','proj_cred','ws1','ws1')`);
  await db.rows(`insert into tasks (id, workstream_id, title) values ('task1','ws1','Task')`);
  await db.rows(
    `insert into runs (id, task_id, workstream_id, adapter, status, profile_id)
     values ('r1','task1','ws1','claude','leased','prof_test')`,
  );
  assert.equal(await credentialHasCapacity(db, "prof_test", { runId: "r2" }), false, "a leased run holds the window");
  assert.equal(await credentialHasCapacity(db, "prof_test", { runId: "r1" }), true, "the same run does not block itself");
  await db.rows(`update runs set status='completed' where id='r1'`);
  assert.equal(await credentialHasCapacity(db, "prof_test", { runId: "r2" }), true);
  await db.close();
});
