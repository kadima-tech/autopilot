import assert from "node:assert/strict";
import test from "node:test";
import rawVectors from "../../../crates/contracts/data/harness-credentials.vectors.json";
import {
  type CredentialCiphertext,
  type RecoveryWrap,
  type SealedBoxEnvelope,
  CREDENTIAL_AAD,
  harnessCredentialSpecs,
  REFRESH_TOKEN_REFUSAL,
  VaultRecipientSchema,
  createRecoveryKey,
  credentialSpecForHarness,
  credentialSpecForKind,
  decryptHarnessCredential,
  encryptHarnessCredential,
  formatRecoveryKey,
  isCredentialCiphertext,
  isHarnessCredentialKind,
  isRecoveryWrap,
  isSealedBoxEnvelope,
  looksLikeRefreshTokenLogin,
  normalizeRecoveryKey,
  openSealedVaultKey,
  parseRecoveryKey,
  refreshTokenLoginFile,
  refreshTokenRefusal,
  restoreVaultKey,
  sealVaultKeyForRecipient,
  wrapVaultKeyForRecovery,
} from "./harness-credentials";

interface Vectors {
  vaultKey: string;
  recipientA: { secretKey: string; publicKey: string };
  recipientB: { secretKey: string; publicKey: string };
  ephemeralSecretKey: string;
  ephemeralPublicKey: string;
  sealedForA: SealedBoxEnvelope;
  sealedForB: SealedBoxEnvelope;
  credential: { plaintext: string; nonce: string; envelope: CredentialCiphertext };
  recovery: { key: string; salt: string; nonce: string; wrap: RecoveryWrap };
}

const vectors = rawVectors as Vectors;

const bytes = (start: number, length: number): Uint8Array =>
  new Uint8Array(Array.from({ length }, (_, index) => (start + index) & 255));
const b64 = (value: Uint8Array): string => Buffer.from(value).toString("base64url");

test("every harness that accepts a headless credential has exactly one spec", () => {
  const harnesses = harnessCredentialSpecs().map((spec) => spec.harnessId);
  // Declared by each harness module; listed in catalog order.
  assert.deepEqual([...harnesses].sort(), ["claude", "codex", "dsh", "grok", "opencode"]);
  assert.equal(new Set(harnesses).size, harnesses.length);
  for (const spec of harnessCredentialSpecs()) {
    assert.equal(credentialSpecForHarness(spec.harnessId)?.envVar, spec.envVar);
    assert.equal(credentialSpecForKind(spec.kind)?.harnessId, spec.harnessId);
    assert.equal(isHarnessCredentialKind(spec.kind), true);
    assert.ok(spec.help.length > 0);
  }
  assert.equal(credentialSpecForHarness("antigravity"), null);
  assert.equal(isHarnessCredentialKind("plaintext"), false);
});

test("refresh-token logins are refused and point at the headless alternative", () => {
  const claudeKeychain = JSON.stringify({
    claudeAiOauth: { accessToken: "sk-ant-oat01-live", refreshToken: "refresh" },
  });
  const codexAuth = JSON.stringify({
    tokens: { access_token: "access", refresh_token: "refresh", id_token: "id" },
    OPENAI_API_KEY: null,
  });
  for (const blob of [claudeKeychain, codexAuth]) {
    assert.equal(looksLikeRefreshTokenLogin(blob), true);
    assert.equal(refreshTokenRefusal(blob), REFRESH_TOKEN_REFUSAL);
    assert.match(REFRESH_TOKEN_REFUSAL, /CLAUDE_CODE_OAUTH_TOKEN/);
    assert.match(REFRESH_TOKEN_REFUSAL, /API key/);
  }
  // A plain headless token and an API key are not login blobs.
  assert.equal(looksLikeRefreshTokenLogin("sk-ant-oat01-abc"), false);
  assert.equal(looksLikeRefreshTokenLogin("sk-proj-abc"), false);
  assert.equal(refreshTokenRefusal("sk-proj-abc"), null);
  assert.equal(refreshTokenLoginFile("/home/u/.claude/.credentials.json"), "claude");
  assert.equal(refreshTokenLoginFile("C:\\Users\\u\\.codex\\auth.json"), "codex");
  assert.equal(refreshTokenLoginFile("settings.json"), null);
});

test("the vault key seals to the contract's recipient key and opens with its secret", async () => {
  assert.deepEqual(
    await sealVaultKeyForRecipient(vectors.vaultKey, vectors.recipientA.publicKey, {
      ephemeralSecretKey: vectors.ephemeralSecretKey,
    }),
    vectors.sealedForA,
  );
  assert.deepEqual(
    await sealVaultKeyForRecipient(vectors.vaultKey, vectors.recipientB.publicKey, {
      ephemeralSecretKey: vectors.ephemeralSecretKey,
    }),
    vectors.sealedForB,
  );
  assert.equal(
    await openSealedVaultKey(vectors.sealedForA, vectors.recipientA.secretKey),
    vectors.vaultKey,
  );
  assert.equal(
    await openSealedVaultKey(vectors.sealedForB, vectors.recipientB.secretKey),
    vectors.vaultKey,
  );
  await assert.rejects(
    openSealedVaultKey(vectors.sealedForA, vectors.recipientB.secretKey),
    /incorrect key pair/,
  );
});

test("the credential AEAD matches the cross-language vector and binds the AAD", async () => {
  assert.deepEqual(
    await encryptHarnessCredential(vectors.vaultKey, vectors.credential.plaintext, {
      nonce: vectors.credential.nonce,
    }),
    vectors.credential.envelope,
  );
  assert.equal(
    await decryptHarnessCredential(vectors.vaultKey, vectors.credential.envelope),
    vectors.credential.plaintext,
  );
  await assert.rejects(
    decryptHarnessCredential(vectors.vaultKey, vectors.credential.envelope, "another domain"),
    /decrypt|incorrect/i,
  );
  assert.equal(JSON.stringify(vectors.credential.envelope).includes(vectors.credential.plaintext), false);
  assert.equal(isCredentialCiphertext(vectors.credential.envelope), true);
  assert.equal(isCredentialCiphertext({ ...vectors.credential.envelope, alg: "aes-gcm" }), false);
  assert.equal(isCredentialCiphertext({ ...vectors.credential.envelope, nonce: "short" }), false);
});

test("a credential that is a refresh-token login is refused before encryption", async () => {
  await assert.rejects(
    encryptHarnessCredential(vectors.vaultKey, JSON.stringify({ claudeAiOauth: { refreshToken: "x" } })),
    new RegExp(REFRESH_TOKEN_REFUSAL.slice(0, 30)),
  );
});

test("the recovery wrap restores the vault on a fresh device", async () => {
  assert.deepEqual(
    await wrapVaultKeyForRecovery(vectors.vaultKey, vectors.recovery.key, {
      salt: vectors.recovery.salt,
      nonce: vectors.recovery.nonce,
    }),
    vectors.recovery.wrap,
  );
  assert.equal(await restoreVaultKey(vectors.recovery.wrap, vectors.recovery.key), vectors.vaultKey);
  const other = formatRecoveryKey(bytes(0xff, 32));
  await assert.rejects(restoreVaultKey(vectors.recovery.wrap, other), /does not open this vault/);
  assert.equal(isRecoveryWrap(vectors.recovery.wrap), true);
  assert.equal(isRecoveryWrap({ ...vectors.recovery.wrap, salt: "short" }), false);
});

test("the recovery key is human-readable and normalisation is lossless", () => {
  const raw = bytes(0x10, 32);
  const formatted = formatRecoveryKey(raw);
  assert.match(formatted, /^VRK(-[0-9A-F]{8}){8}$/);
  assert.deepEqual(parseRecoveryKey(formatted), raw);
  assert.deepEqual(parseRecoveryKey(formatted.toLowerCase().replaceAll("-", " ")), raw);
  assert.equal(normalizeRecoveryKey(formatted.toLowerCase()), formatted);
  assert.equal(parseRecoveryKey("VRK-nope"), null);
});

test("a generated recovery key round-trips", async () => {
  const key = await createRecoveryKey();
  assert.match(key, /^VRK(-[0-9A-F]{8}){8}$/);
  assert.ok(parseRecoveryKey(key));
});

test("the wire schemas accept only the fixed algorithms and shapes", () => {
  assert.equal(isSealedBoxEnvelope(vectors.sealedForA), true);
  assert.equal(isSealedBoxEnvelope({ ...vectors.sealedForA, alg: "rsa" }), false);
  assert.equal(isSealedBoxEnvelope({ ...vectors.sealedForA, ephemeralPublicKey: "ed25519:abc" }), false);
  assert.equal(
    VaultRecipientSchema.safeParse({
      kind: "runtime",
      id: "rt_1",
      fingerprint: "rtfp-E805-33A1-553B-90EF-3A88",
      envelope: vectors.sealedForA,
    }).success,
    true,
  );
  assert.equal(
    VaultRecipientSchema.safeParse({ kind: "runtime", id: "rt_1", envelope: { v: 2 } }).success,
    false,
  );
});

test("the credential AAD is a fixed scheme value", () => {
  assert.equal(CREDENTIAL_AAD, "autopilot.harness-credential.v1");
  assert.equal(b64(bytes(0, 32)), vectors.vaultKey);
});
