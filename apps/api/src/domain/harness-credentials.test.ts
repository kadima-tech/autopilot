import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import test from "node:test";
import {
  createRecoveryKey,
  createVaultKey,
  decryptHarnessCredential,
  encryptHarnessCredential,
  isRecoveryWrap,
  openSealedVaultKey,
  restoreVaultKey,
  runtimeFingerprint,
  sealVaultKeyForRecipient,
  wrapVaultKeyForRecovery,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import { listAccounts, noteCredentialOutcome, rejectedAccounts } from "./accounts";
import {
  credentialProbesForRuntime,
  credentialSummaries,
  getVault,
  leaseCredentialFor,
  rewrapVault,
  rotateVault,
  saveCredential,
  saveVault,
  vaultEnvelopeForRuntime,
} from "./harness-credentials";
import {
  approveClientDevice,
  registerClientDevice,
  removeClientDevice,
} from "./client-devices";
import { importProfile, listProfiles } from "./harness-profiles";
import { getVaultRotation, getVaultSettings } from "./vault-settings";
import { removeRuntime } from "./runtime-identity";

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

  // A refusal is shown on the account, which stays usable, and rotating the credential clears it.
  const account = async () => (await listAccounts(db)).find((entry) => entry.profileId === "prof_test")!;
  assert.deepEqual([(await account()).status, (await account()).detail], ["ready", null]);
  await noteCredentialOutcome(db, "prof_test", "failed", "Error: credential rejected: claude refused CLAUDE_CODE_OAUTH_TOKEN. Rotate it in Settings.");
  assert.deepEqual([...(await rejectedAccounts(db))], ["prof_test"]);
  assert.equal((await account()).status, "ready");
  assert.match((await account()).detail!, /refused this credential\. Rotate it/);
  await noteCredentialOutcome(db, "prof_test", "failed", "The harness crashed");
  await noteCredentialOutcome(db, "prof_test", "cancelled", null);
  assert.equal((await rejectedAccounts(db)).size, 1, "only a turn that completes, or a rotation, clears the mark");
  assert.equal((await saveCredential(db, { profileId: "prof_test", kind: "claude_code_oauth_token", ciphertext: await encryptHarnessCredential(vaultKey, "sk-ant-oat01-rotated") })).ok, true);
  assert.equal((await rejectedAccounts(db)).size, 0);
  assert.equal((await account()).detail, null);
  // A push the forge refused is not the harness refusing its account.
  await noteCredentialOutcome(
    db,
    "prof_test",
    "failed",
    "The work is committed on Studio but was not pushed. Could not push ws to https://github.com/o/r.git: remote: Invalid username or token. fatal: Authentication failed for 'https://github.com/o/r.git'.",
  );
  assert.equal((await rejectedAccounts(db)).size, 0);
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


/* ------------------------------------------------------------------ */
/* Settings: rotate, revoke, audit                                     */
/* ------------------------------------------------------------------ */

test("rotating a credential changes every next lease while the in-flight lease keeps the old ciphertext", async () => {
  const db = await openMemoryDb();
  const first = await seed(db);
  await seedProfile(db);
  const second = recipient();
  await db.rows(
    `insert into runtimes (id, name, token, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ('rt_second','Second','token2',$1,$2,'approved',false)`,
    [second.publicKey, second.fingerprint],
  );
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  assert.equal(
    (await saveVault(db, {
      recoveryWrap,
      recipients: [
        await vaultFor(first, vaultKey),
        { kind: "runtime", id: "rt_second", fingerprint: second.fingerprint, envelope: await sealVaultKeyForRecipient(vaultKey, second.publicKey) },
      ],
    })).ok,
    true,
  );
  const oldCiphertext = await encryptHarnessCredential(vaultKey, "sk-ant-oat01-old-value");
  assert.equal((await saveCredential(db, { profileId: "prof_test", kind: "claude_code_oauth_token", ciphertext: oldCiphertext })).ok, true);

  // The lease copies the ciphertext, so this object is the in-flight run's value.
  const inFlight = await leaseCredentialFor(db, "rt_test", "prof_test");
  assert.equal(inFlight.ok, true);
  if (!inFlight.ok) return;
  assert.deepEqual(inFlight.credential?.ciphertext, oldCiphertext);

  const newCiphertext = await encryptHarnessCredential(vaultKey, "sk-ant-oat01-new-value");
  const rotated = await saveCredential(db, { profileId: "prof_test", kind: "claude_code_oauth_token", ciphertext: newCiphertext });
  assert.equal(rotated.ok, true);
  // The already-granted lease still carries what it started with.
  assert.deepEqual(inFlight.credential?.ciphertext, oldCiphertext);

  const next = await leaseCredentialFor(db, "rt_second", "prof_test");
  assert.equal(next.ok, true);
  if (!next.ok) return;
  assert.deepEqual(next.credential?.ciphertext, newCiphertext, "the next lease on every approved runtime uses the new value");
  assert.equal(await decryptHarnessCredential(vaultKey, next.credential!.ciphertext), "sk-ant-oat01-new-value");

  const settings = await getVaultSettings(db);
  assert.equal(settings.credentials.length, 1);
  assert.notEqual(settings.credentials[0]?.lastUsedAt, null);
  assert.ok(settings.audit.some((entry) => entry.action === "credential.rotate" && entry.actorId === "local-user"));
  await db.close();
});

test("revoking a runtime deletes its wrap, refuses leases and keeps the remaining runtime working", async () => {
  const db = await openMemoryDb();
  const removed = await seed(db);
  await seedProfile(db);
  const survivor = recipient();
  await db.rows(
    `insert into runtimes (id, name, token, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ('rt_survivor','Survivor','token2',$1,$2,'approved',false)`,
    [survivor.publicKey, survivor.fingerprint],
  );
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  assert.equal(
    (await saveVault(db, {
      recoveryWrap,
      recipients: [
        await vaultFor(removed, vaultKey),
        { kind: "runtime", id: "rt_survivor", fingerprint: survivor.fingerprint, envelope: await sealVaultKeyForRecipient(vaultKey, survivor.publicKey) },
      ],
    })).ok,
    true,
  );
  const ciphertext = await encryptHarnessCredential(vaultKey, "sk-ant-oat01-revoke");
  assert.equal((await saveCredential(db, { profileId: "prof_test", kind: "claude_code_oauth_token", ciphertext })).ok, true);

  assert.equal(await removeRuntime(db, "rt_test", "local-user"), true);
  assert.equal(await vaultEnvelopeForRuntime(db, "rt_test", removed.fingerprint), null);
  assert.deepEqual(await credentialProbesForRuntime(db, "rt_test", removed.fingerprint), []);
  const refused = await leaseCredentialFor(db, "rt_test", "prof_test");
  assert.equal(refused.ok, false);
  if (!refused.ok) assert.match(refused.error, /not approved/);

  const survivorLease = await leaseCredentialFor(db, "rt_survivor", "prof_test");
  assert.equal(survivorLease.ok, true);
  if (survivorLease.ok) assert.deepEqual(survivorLease.credential?.ciphertext, ciphertext);

  const settings = await getVaultSettings(db);
  const revoked = settings.devices.find((device) => device.id === "rt_test");
  assert.equal(revoked?.approvalState, "removed");
  assert.equal(revoked?.wrapped, false);
  assert.ok(settings.audit.some((entry) => entry.action === "runtime.revoke" && entry.subjectId === "rt_test"));
  await db.close();
});

test("vault rotation re-wraps every remaining device and a revoked runtime cannot decrypt the new ciphertext", async () => {
  const db = await openMemoryDb();
  const first = await seed(db);
  await seedProfile(db);
  const revoked = recipient();
  await db.rows(
    `insert into runtimes (id, name, token, public_key, fingerprint, approval_state, legacy_unclaimed)
     values ('rt_revoked','Revoked','token2',$1,$2,'approved',false)`,
    [revoked.publicKey, revoked.fingerprint],
  );
  const deviceKey = recipient();
  const registered = await registerClientDevice(db, {
    name: "Studio Mac",
    os: "darwin",
    arch: "arm64",
    publicKey: deviceKey.publicKey,
  });
  assert.equal(registered.ok, true);
  if (!registered.ok) return;
  assert.equal(await approveClientDevice(db, registered.device.id, "local-user"), true);

  const oldVaultKey = await createVaultKey();
  const recoveryKey = await createRecoveryKey();
  const oldRecoveryWrap = await wrapVaultKeyForRecovery(oldVaultKey, recoveryKey);
  assert.equal(
    (await saveVault(db, {
      recoveryWrap: oldRecoveryWrap,
      recipients: [
        await vaultFor(first, oldVaultKey),
        { kind: "runtime", id: "rt_revoked", fingerprint: revoked.fingerprint, envelope: await sealVaultKeyForRecipient(oldVaultKey, revoked.publicKey) },
        { kind: "device", id: registered.device.id, fingerprint: deviceKey.fingerprint, envelope: await sealVaultKeyForRecipient(oldVaultKey, deviceKey.publicKey) },
      ],
    })).ok,
    true,
  );
  const plaintext = "sk-ant-oat01-rotate-everything";
  const oldCiphertext = await encryptHarnessCredential(oldVaultKey, plaintext);
  assert.equal((await saveCredential(db, { profileId: "prof_test", kind: "claude_code_oauth_token", ciphertext: oldCiphertext })).ok, true);

  // Revoke one runtime before rotating. Its wrap is gone, and it must never
  // receive the new one.
  assert.equal(await removeRuntime(db, "rt_revoked", "local-user"), true);
  const rotationRead = await getVaultRotation(db);
  assert.equal(rotationRead.credentials.length, 1);
  const rowId = rotationRead.credentials[0]!.id;

  const newVaultKey = await createVaultKey();
  const newCiphertext = await encryptHarnessCredential(
    newVaultKey,
    await decryptHarnessCredential(oldVaultKey, oldCiphertext),
  );
  const newRecoveryWrap = await wrapVaultKeyForRecovery(newVaultKey, recoveryKey);
  const rotated = await rotateVault(db, {
    recoveryWrap: newRecoveryWrap,
    recipients: [
      await vaultFor(first, newVaultKey),
      { kind: "device", id: registered.device.id, fingerprint: deviceKey.fingerprint, envelope: await sealVaultKeyForRecipient(newVaultKey, deviceKey.publicKey) },
    ],
    credentials: [{ id: rowId, ciphertext: newCiphertext }],
  });
  assert.equal(rotated.ok, true);

  // Every remaining device opens the new key and decrypts the re-encrypted value.
  const survivorEnvelope = await vaultEnvelopeForRuntime(db, "rt_test", first.fingerprint);
  assert.ok(survivorEnvelope);
  const survivorKey = await openSealedVaultKey(survivorEnvelope!, first.secretKey);
  assert.equal(survivorKey, newVaultKey);
  assert.equal(await decryptHarnessCredential(survivorKey, newCiphertext), plaintext);

  const deviceRows = await db.rows<any>(
    `select envelope from credential_vault_recipients where recipient_kind='device' and recipient_id=$1`,
    [registered.device.id],
  );
  assert.equal(deviceRows.length, 1);
  const deviceKeyOpened = await openSealedVaultKey(deviceRows[0].envelope, deviceKey.secretKey);
  assert.equal(deviceKeyOpened, newVaultKey);

  // The revoked runtime has no wrap and its old key cannot open anything rotated.
  assert.equal(await vaultEnvelopeForRuntime(db, "rt_revoked", revoked.fingerprint), null);
  await assert.rejects(() => decryptHarnessCredential(oldVaultKey, newCiphertext));
  // The user's recovery key still restores the new vault key.
  assert.equal(await restoreVaultKey(newRecoveryWrap, recoveryKey), newVaultKey);

  const settings = await getVaultSettings(db);
  assert.equal(settings.devices.find((device) => device.id === "rt_test")?.wrapped, true);
  assert.equal(settings.devices.find((device) => device.id === registered.device.id)?.wrapped, true);
  assert.equal(settings.devices.find((device) => device.id === "rt_revoked")?.wrapped, false);
  assert.ok(settings.audit.some((entry) => entry.action === "vault.rotate"));
  assert.ok(settings.audit.some((entry) => entry.action === "device.approve" && entry.subjectId === registered.device.id));

  // A partial rotation is refused and changes nothing.
  const before = await db.one<any>(`select ciphertext::text as text from harness_credentials where id=$1`, [rowId]);
  const partial = await rotateVault(db, {
    recoveryWrap: newRecoveryWrap,
    recipients: [await vaultFor(first, newVaultKey)],
    credentials: [],
  });
  assert.equal(partial.ok, false);
  if (!partial.ok) assert.match(partial.error, /missing credential/);
  const after = await db.one<any>(`select ciphertext::text as text from harness_credentials where id=$1`, [rowId]);
  assert.equal(after.text, before.text);
  await db.close();
});

test("revoking a client device deletes its wrapped copy and records who did it", async () => {
  const db = await openMemoryDb();
  const key = await seed(db);
  const vaultKey = await createVaultKey();
  const recoveryWrap = await wrapVaultKeyForRecovery(vaultKey, await createRecoveryKey());
  const device = recipient();
  const registered = await registerClientDevice(db, {
    name: "MacBook Air",
    os: "darwin",
    publicKey: device.publicKey,
  });
  assert.equal(registered.ok, true);
  if (!registered.ok) return;
  assert.equal((await saveVault(db, { recoveryWrap, recipients: [await vaultFor(key, vaultKey)] })).ok, true);
  assert.equal(await approveClientDevice(db, registered.device.id, "local-user"), true);
  assert.equal(
    (await rewrapVault(db, {
      recipients: [
        await vaultFor(key, vaultKey),
        { kind: "device", id: registered.device.id, fingerprint: device.fingerprint, envelope: await sealVaultKeyForRecipient(vaultKey, device.publicKey) },
      ],
    })).ok,
    true,
  );
  assert.equal((await getVaultSettings(db)).devices.find((row) => row.id === registered.device.id)?.wrapped, true);

  assert.equal(await removeClientDevice(db, registered.device.id, "local-user"), true);
  const settings = await getVaultSettings(db);
  const revoked = settings.devices.find((row) => row.id === registered.device.id);
  assert.equal(revoked?.approvalState, "removed");
  assert.equal(revoked?.wrapped, false);
  assert.ok(settings.audit.some((entry) => entry.action === "device.revoke" && entry.subjectId === registered.device.id));
  await db.close();
});

test("Settings lists a computer once when its app and its worker report the same machine", async (t) => {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await seed(db);
  await db.rows(
    `update runtimes set name = 'runtime-mbp.home', host = 'mbp.home', machine_id = 'mach_same',
       capabilities = $1::jsonb where id = 'rt_test'`,
    [JSON.stringify({ harnesses: [{ id: "codex", name: "Codex CLI", installed: true, status: "ready" }, { id: "grok", name: "Grok Build", installed: false, status: "missing" }] })],
  );
  const app = recipient();
  const registered = await registerClientDevice(db, {
    name: "Sjaak's MacBook Pro",
    host: "MBP.local",
    os: "macos",
    arch: "aarch64",
    machineId: "mach_same",
    publicKey: app.publicKey,
  });
  assert.equal(registered.ok, true);
  const other = recipient();
  await registerClientDevice(db, { name: "Studio", machineId: "mach_other", publicKey: other.publicKey });

  const settings = await getVaultSettings(db);
  assert.equal(settings.devices.length, 3, "the keys are still listed individually");
  const macbook = settings.computers.find((computer) => computer.id === "machine:mach_same");
  assert.ok(macbook);
  assert.equal(macbook.name, "Sjaak's MacBook Pro", "the person's name for the machine wins over a generated one");
  assert.deepEqual(macbook.roles, ["worker", "app"]);
  assert.deepEqual(macbook.harnesses, ["Codex CLI"], "only harnesses the worker reported ready");
  assert.equal(macbook.approvalState, "pending", "the app's new key still needs approval");
  assert.deepEqual(macbook.keys.map((key) => key.kind).sort(), ["device", "runtime"]);
  assert.equal(settings.computers.length, 2);

  // A later registration without a machine id (an older app build) keeps the stored one.
  await registerClientDevice(db, { name: "Sjaak's MacBook Pro", publicKey: app.publicKey });
  const again = await getVaultSettings(db);
  assert.equal(again.computers.find((computer) => computer.id === "machine:mach_same")?.keys.length, 2);
});
