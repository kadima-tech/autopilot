import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  createVaultKey,
  encryptHarnessCredential,
  sealVaultKeyForRecipient,
  type LeaseCredential,
} from "@autopilot/contracts";
import { FileSecretStore, loadOrCreateRuntimeIdentity } from "./identity";
import {
  Redactor,
  credentialRejectedMessage,
  decryptLeaseCredential,
  looksLikeCredentialRejection,
  redactSecrets,
  unsealVaultKey,
} from "./run-credential";

async function tempDir(t: { after(fn: () => Promise<void>): void }): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-run-credential-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

function leaseCredential(vaultKey: string, value: string): Promise<LeaseCredential> {
  return encryptHarnessCredential(vaultKey, value).then((ciphertext) => ({
    profileId: "prof_work",
    kind: "claude_code_oauth_token" as const,
    envVar: "CLAUDE_CODE_OAUTH_TOKEN",
    ciphertext,
  }));
}

test("the runtime's private half unseals the vault key the contract sealed to its public key", async (t) => {
  const dir = await tempDir(t);
  const identity = await loadOrCreateRuntimeIdentity("rt_test", {
    store: new FileSecretStore(dir),
  });
  const vaultKey = await createVaultKey();
  const envelope = await sealVaultKeyForRecipient(vaultKey, identity.publicKey);
  assert.equal(await unsealVaultKey(envelope, identity), vaultKey);

  const other = await loadOrCreateRuntimeIdentity("rt_other", { store: new FileSecretStore(dir) });
  await assert.rejects(unsealVaultKey(envelope, other), /could not unwrap the vault key/);
  assert.equal(identity.secretKey.length, 43, "raw X25519 secret is base64url of exactly 32 bytes");
});

test("a lease credential decrypts only under the vault key that encrypted it", async () => {
  const vaultKey = await createVaultKey();
  const credential = await leaseCredential(vaultKey, "sk-ant-oat01-secret");
  const opened = await decryptLeaseCredential(vaultKey, credential);
  assert.deepEqual(opened, {
    profileId: "prof_work",
    kind: "claude_code_oauth_token",
    envVar: "CLAUDE_CODE_OAUTH_TOKEN",
    value: "sk-ant-oat01-secret",
  });

  const otherVault = await createVaultKey();
  await assert.rejects(decryptLeaseCredential(otherVault, credential), (error: Error) => {
    assert.match(error.message, /credential rejected/);
    assert.match(error.message, /Rotate it in Settings/);
    assert.equal(error.message.includes("sk-ant-oat01-secret"), false);
    return true;
  });
});

test("redaction removes the exact credential from text, nested events and objects", () => {
  const secret = "sk-ant-oat01-redact-me";
  assert.equal(redactSecrets(`a ${secret} b ${secret}`, [secret]), "a [redacted] b [redacted]");
  const redactor = new Redactor([]).add(secret);
  assert.equal(
    JSON.stringify(redactor.value({ text: `x ${secret}`, nested: [{ token: secret }] })),
    JSON.stringify({ text: "x [redacted]", nested: [{ token: "[redacted]" }] }),
  );
  assert.equal(redactSecrets("no secret here", [secret]), "no secret here");
});

test("only provider/auth failures become the rotate-in-Settings reason", () => {
  assert.equal(looksLikeCredentialRejection("401 Unauthorized"), true);
  assert.equal(looksLikeCredentialRejection("invalid api key"), true);
  assert.equal(looksLikeCredentialRejection("Authentication failed"), true);
  assert.equal(looksLikeCredentialRejection("permission denied: worktree is read-only"), false);
  assert.equal(
    credentialRejectedMessage("claude", "CLAUDE_CODE_OAUTH_TOKEN"),
    "credential rejected: claude refused CLAUDE_CODE_OAUTH_TOKEN. Rotate it in Settings.",
  );
});
