/**
 * The native app's side of the harness-credential vault, as a client of the
 * API does it, for the contract tests. The algorithms are those of
 * `crates/contracts/src/harness_credentials.rs` and `runtime_identity.rs`.
 */
import { createHash, hkdfSync, randomBytes } from "node:crypto";
import sodium from "libsodium-wrappers";

const KEY_BYTES = 32;
const NONCE_BYTES = 24;
const RECOVERY_SALT_BYTES = 16;
const CREDENTIAL_AAD = "autopilot.harness-credential.v1";
const RECOVERY_LABEL = "autopilot.vault.recovery.v1";

const encode = (bytes: Uint8Array): string => Buffer.from(bytes).toString("base64url");
const decode = (value: string): Uint8Array => new Uint8Array(Buffer.from(value, "base64url"));
const x25519 = (publicKey: string): Uint8Array => decode(publicKey.replace(/^x25519:/, ""));

export async function createVaultKey(): Promise<string> {
  return encode(randomBytes(KEY_BYTES));
}

/** `VRK-` and 32 random bytes in groups of eight uppercase hex characters. */
export async function createRecoveryKey(): Promise<string> {
  return `VRK-${(randomBytes(KEY_BYTES).toString("hex").toUpperCase().match(/.{8}/g) ?? []).join("-")}`;
}

export async function sealVaultKeyForRecipient(vaultKey: string, recipientPublicKey: string) {
  await sodium.ready;
  const recipient = x25519(recipientPublicKey);
  const ephemeralSecret = sodium.randombytes_buf(KEY_BYTES);
  const ephemeralPublic = sodium.crypto_scalarmult_base(ephemeralSecret);
  const nonce = sodium.crypto_generichash(sodium.crypto_box_NONCEBYTES, new Uint8Array([...ephemeralPublic, ...recipient]), null);
  return {
    v: 1,
    alg: "x25519-xsalsa20-poly1305-sealedbox",
    ephemeralPublicKey: `x25519:${encode(ephemeralPublic)}`,
    ciphertext: encode(sodium.crypto_box_easy(decode(vaultKey), nonce, recipient, ephemeralSecret)),
  };
}

export async function encryptHarnessCredential(vaultKey: string, plaintext: string) {
  await sodium.ready;
  const nonce = sodium.randombytes_buf(NONCE_BYTES);
  const aad = new TextEncoder().encode(CREDENTIAL_AAD);
  const ciphertext = sodium.crypto_aead_xchacha20poly1305_ietf_encrypt(new TextEncoder().encode(plaintext), aad, null, nonce, decode(vaultKey));
  return { v: 1, alg: "xchacha20poly1305-ietf", nonce: encode(nonce), ciphertext: encode(ciphertext) };
}

export async function wrapVaultKeyForRecovery(vaultKey: string, recoveryKey: string) {
  await sodium.ready;
  const recovery = Buffer.from(recoveryKey.replace(/^VRK-/, "").replace(/-/g, ""), "hex");
  const salt = sodium.randombytes_buf(RECOVERY_SALT_BYTES);
  const nonce = sodium.randombytes_buf(NONCE_BYTES);
  const kek = new Uint8Array(hkdfSync("sha256", recovery, salt, RECOVERY_LABEL, KEY_BYTES));
  const ciphertext = sodium.crypto_aead_xchacha20poly1305_ietf_encrypt(decode(vaultKey), new TextEncoder().encode(RECOVERY_LABEL), null, nonce, kek);
  return { v: 1, alg: "hkdf-sha256+xchacha20poly1305-ietf", salt: encode(salt), nonce: encode(nonce), ciphertext: encode(ciphertext) };
}

/** `rtfp-` and the first ten bytes of SHA-256 over the domain, a NUL and the raw key, in groups of four hex characters. */
export function runtimeFingerprint(publicKey: string): string {
  const digest = createHash("sha256").update("autopilot.runtime-key.v1").update("\0").update(x25519(publicKey)).digest();
  return `rtfp-${(digest.subarray(0, 10).toString("hex").toUpperCase().match(/.{4}/g) ?? []).join("-")}`;
}
