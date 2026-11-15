/*
 * Harness credentials: one scheme, defined here and ported once to
 * `apps/native/shared` for the native client.
 *
 * A headless harness credential (Claude Code's `CLAUDE_CODE_OAUTH_TOKEN`,
 * Codex's `OPENAI_API_KEY`, or a provider key for OpenCode/Grok/DeepSeek) is
 * entered once in the native app. The app owns a random 32-byte vault key in
 * the OS secure store and encrypts the credential with XChaCha20-Poly1305.
 * The control plane only ever receives that ciphertext.
 *
 * The vault key must reach an approved runtime without the control plane
 * learning it. That is a libsodium sealed box: X25519 ephemeral-static
 * Diffie-Hellman, XSalsa20-Poly1305, with the nonce derived exactly as
 * libsodium's `crypto_box_seal` does. A recovery key wraps a second copy under
 * HKDF-SHA256 + XChaCha20-Poly1305 so a fresh device can restore the vault.
 *
 * The construction is deliberately fixed: no algorithm is chosen at runtime,
 * every envelope names its algorithm, and the fixed test vectors in
 * `harness-credentials.vectors.json` are consumed by both this implementation
 * and its Rust port.
 *
 * Limit: this protects stored credentials and backups. It does not protect a
 * credential from a compromised approved runtime, because that runtime is
 * given the plaintext to run the harness.
 */

import { hkdfSync } from "node:crypto";
import sodium from "libsodium-wrappers";
import { z } from "zod";
import { normalizeRuntimePublicKey } from "./runtime-identity";

/* ------------------------------------------------------------------ */
/* Credential catalogue                                                */
/* ------------------------------------------------------------------ */

/**
 * The headless credential a harness accepts.
 *
 * Deliberately one kind per harness: the ticket is storage and attachment, so
 * a credential editor must not invent a provider matrix. `envVar` is what the
 * run will receive in #263; it is recorded here so the API, the native app and
 * the worker cannot disagree about the name.
 */
export type HarnessCredentialKind =
  | "claude_code_oauth_token"
  | "openai_api_key"
  | "opencode_api_key"
  | "xai_api_key"
  | "deepseek_api_key";

export interface HarnessCredentialSpec {
  /** `HARNESS_CATALOG` id. */
  harnessId: string;
  kind: HarnessCredentialKind;
  /** What the native form calls it. */
  label: string;
  /** The environment variable the run receives in #263. */
  envVar: string;
  placeholder: string;
  /** One sentence next to the field. */
  help: string;
  maxLength: number;
}

export const HARNESS_CREDENTIAL_SPECS: readonly HarnessCredentialSpec[] = [
  {
    harnessId: "claude",
    kind: "claude_code_oauth_token",
    label: "Claude Code OAuth token",
    envVar: "CLAUDE_CODE_OAUTH_TOKEN",
    placeholder: "sk-ant-oat01-…",
    help: "Create a long-lived headless token with `claude setup-token`. The macOS keychain login is a refresh token and is refused.",
    maxLength: 4096,
  },
  {
    harnessId: "codex",
    kind: "openai_api_key",
    label: "OpenAI API key",
    envVar: "OPENAI_API_KEY",
    placeholder: "sk-…",
    help: "Use a platform API key. A Codex `auth.json` login is a refresh token and is refused.",
    maxLength: 4096,
  },
  {
    harnessId: "opencode",
    kind: "opencode_api_key",
    label: "OpenCode provider API key",
    envVar: "OPENCODE_API_KEY",
    placeholder: "Provider key",
    help: "The provider key OpenCode should use for this profile.",
    maxLength: 4096,
  },
  {
    harnessId: "grok",
    kind: "xai_api_key",
    label: "xAI API key",
    envVar: "XAI_API_KEY",
    placeholder: "xai-…",
    help: "The xAI API key Grok Build uses for this profile.",
    maxLength: 4096,
  },
  {
    harnessId: "dsh",
    kind: "deepseek_api_key",
    label: "DeepSeek API key",
    envVar: "DEEPSEEK_API_KEY",
    placeholder: "sk-…",
    help: "The DeepSeek API key used by the `deepseek-official` route.",
    maxLength: 4096,
  },
];

const BY_HARNESS = new Map(HARNESS_CREDENTIAL_SPECS.map((spec) => [spec.harnessId, spec]));
const BY_KIND = new Map(HARNESS_CREDENTIAL_SPECS.map((spec) => [spec.kind, spec]));

export function credentialSpecForHarness(harnessId: unknown): HarnessCredentialSpec | null {
  return typeof harnessId === "string" ? (BY_HARNESS.get(harnessId) ?? null) : null;
}

export function credentialSpecForKind(kind: unknown): HarnessCredentialSpec | null {
  return typeof kind === "string" ? (BY_KIND.get(kind as HarnessCredentialKind) ?? null) : null;
}

export function isHarnessCredentialKind(value: unknown): value is HarnessCredentialKind {
  return credentialSpecForKind(value) !== null;
}

export const HarnessCredentialKindSchema = z.enum([
  "claude_code_oauth_token",
  "openai_api_key",
  "opencode_api_key",
  "xai_api_key",
  "deepseek_api_key",
]);

/* ------------------------------------------------------------------ */
/* Refresh-token refusal                                               */
/* ------------------------------------------------------------------ */

/**
 * Why a stored sign-in cannot be attached.
 *
 * Claude Code's keychain login and Codex's `auth.json` both carry a refresh
 * token. A headless run has no interactive person to complete a refresh, so the
 * credential would fail mid-run. The fix is a headless token, not copying the
 * login file.
 */
export const REFRESH_TOKEN_REFUSAL =
  "Claude keychain logins and Codex auth.json hold refresh tokens that a headless run cannot renew. Enter CLAUDE_CODE_OAUTH_TOKEN or an API key instead.";

/** A file that is a refresh-token login rather than headless configuration. */
export function refreshTokenLoginFile(filePath: unknown): "claude" | "codex" | null {
  if (typeof filePath !== "string") return null;
  const base = filePath.trim().split(/[\\/]/).pop()?.toLowerCase() ?? "";
  if (base === ".credentials.json" || base === "credentials.json") return "claude";
  if (base === "auth.json") return "codex";
  return null;
}

/**
 * Whether a pasted value is a refresh-token login blob.
 *
 * Tokens themselves are opaque strings, so this only matches the JSON shapes
 * Claude Code and Codex write. Detection is intentionally broader than one
 * exact schema: a user pasting either file should get the refusal, not a
 * credential that expires on the next run.
 */
export function looksLikeRefreshTokenLogin(value: unknown): boolean {
  if (typeof value !== "string") return false;
  const text = value.trim();
  if (!text) return false;
  if (/"?(claudeAiOauth|refresh_token|refreshToken|access_token|accessToken)"?\s*:/.test(text)) return true;
  if (!text.startsWith("{")) return false;
  try {
    const parsed = JSON.parse(text) as unknown;
    return isRefreshLoginObject(parsed);
  } catch {
    // Malformed JSON that names the fields is still a login blob.
    return /claudeAiOauth|refresh_token|refreshToken/i.test(text);
  }
}

function isRefreshLoginObject(value: unknown): boolean {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  if ("claudeAiOauth" in record) return true;
  if ("refresh_token" in record || "refreshToken" in record) return true;
  if ("tokens" in record && record.tokens !== null && typeof record.tokens === "object") return true;
  // Codex's auth.json also carries OPENAI_API_KEY beside the OAuth tokens. The
  // file as a whole is still a refresh-token login and must be refused.
  return "access_token" in record || "accessToken" in record;
}

/** The refusal sentence, or null when `value` is safe to treat as a token. */
export function refreshTokenRefusal(value: unknown): string | null {
  return looksLikeRefreshTokenLogin(value) ? REFRESH_TOKEN_REFUSAL : null;
}

/* ------------------------------------------------------------------ */
/* Envelope schemas                                                    */
/* ------------------------------------------------------------------ */

export const VAULT_KEY_BYTES = 32;
export const RECOVERY_KEY_BYTES = 32;
export const RECOVERY_KEY_PREFIX = "VRK";
export const RECOVERY_KEY_HEX_GROUP = 8;
export const RECOVERY_SALT_BYTES = 16;
export const AEAD_NONCE_BYTES = 24;

/** `ephemeral public key || ciphertext`; the nonce is derived, as libsodium does. */
export const SEALED_BOX_ALGORITHM = "x25519-xsalsa20-poly1305-sealedbox";
export const CREDENTIAL_AEAD_ALGORITHM = "xchacha20poly1305-ietf";
export const RECOVERY_AEAD_ALGORITHM = "hkdf-sha256+xchacha20poly1305-ietf";

/** Domain separators; changing one is a new scheme version. */
export const CREDENTIAL_AAD = "autopilot.harness-credential.v1";
export const RECOVERY_AAD = "autopilot.vault.recovery.v1";
export const RECOVERY_INFO = "autopilot.vault.recovery.v1";

export interface SealedBoxEnvelope {
  v: 1;
  alg: typeof SEALED_BOX_ALGORITHM;
  /** `x25519:<base64url>` ephemeral public key. */
  ephemeralPublicKey: string;
  /** base64url of the XSalsa20-Poly1305 ciphertext (includes the tag). */
  ciphertext: string;
}

export interface CredentialCiphertext {
  v: 1;
  alg: typeof CREDENTIAL_AEAD_ALGORITHM;
  /** base64url of the 24-byte XChaCha20 nonce. */
  nonce: string;
  /** base64url of the ciphertext plus Poly1305 tag. */
  ciphertext: string;
}

export interface RecoveryWrap {
  v: 1;
  alg: typeof RECOVERY_AEAD_ALGORITHM;
  /** base64url of the HKDF salt. */
  salt: string;
  /** base64url of the 24-byte XChaCha20 nonce. */
  nonce: string;
  /** base64url of the wrapped vault key plus Poly1305 tag. */
  ciphertext: string;
}

export const SealedBoxEnvelopeSchema = z.object({
  v: z.literal(1),
  alg: z.literal(SEALED_BOX_ALGORITHM),
  ephemeralPublicKey: z.string().min(1),
  ciphertext: z.string().min(1),
});

export const CredentialCiphertextSchema = z.object({
  v: z.literal(1),
  alg: z.literal(CREDENTIAL_AEAD_ALGORITHM),
  nonce: z.string().min(1),
  ciphertext: z.string().min(1),
});

export const RecoveryWrapSchema = z.object({
  v: z.literal(1),
  alg: z.literal(RECOVERY_AEAD_ALGORITHM),
  salt: z.string().min(1),
  nonce: z.string().min(1),
  ciphertext: z.string().min(1),
});

/* ------------------------------------------------------------------ */
/* Encoding helpers                                                    */
/* ------------------------------------------------------------------ */

function encode(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString("base64url");
}

/** Strict base64url: canonical round-trip and exact byte length. */
function decode(value: unknown, length: number): Uint8Array | null {
  if (typeof value !== "string" || !value) return null;
  const bytes = Buffer.from(value, "base64url");
  if (bytes.length !== length) return null;
  if (bytes.toString("base64url") !== value) return null;
  return new Uint8Array(bytes);
}

function decodeAny(value: unknown): Uint8Array | null {
  if (typeof value !== "string" || !value) return null;
  const bytes = Buffer.from(value, "base64url");
  if (bytes.length === 0) return null;
  if (bytes.toString("base64url") !== value) return null;
  return new Uint8Array(bytes);
}

function hasExactLength(value: unknown, length: number): boolean {
  return decode(value, length) !== null;
}

/**
 * An explicit byte option: production passes bytes, test vectors pass the same
 * bytes as canonical base64url (which is how they are stored in JSON).
 */
function optionBytes(value: Uint8Array | string): Uint8Array {
  if (typeof value !== "string") return value;
  const decoded = Buffer.from(value, "base64url");
  if (decoded.length > 0 && decoded.toString("base64url") === value) {
    return new Uint8Array(decoded);
  }
  return new TextEncoder().encode(value);
}

/* ------------------------------------------------------------------ */
/* Vault and recovery keys                                             */
/* ------------------------------------------------------------------ */

/** 32 random bytes, base64url. The value stored in the OS secure store. */
export async function createVaultKey(): Promise<string> {
  await sodium.ready;
  return encode(sodium.randombytes_buf(VAULT_KEY_BYTES));
}

/** `VRK-XXXXXXXX-…`: 32 random bytes in uppercase hex groups. */
export async function createRecoveryKey(): Promise<string> {
  await sodium.ready;
  return formatRecoveryKey(sodium.randombytes_buf(RECOVERY_KEY_BYTES));
}

export function formatRecoveryKey(raw: Uint8Array): string {
  const hex = Buffer.from(raw).toString("hex").toUpperCase();
  const groups = hex.match(new RegExp(`.{1,${RECOVERY_KEY_HEX_GROUP}}`, "g")) ?? [];
  return `${RECOVERY_KEY_PREFIX}-${groups.join("-")}`;
}

/** Parse a recovery key, tolerating case, spaces and hyphens. */
export function parseRecoveryKey(value: unknown): Uint8Array | null {
  if (typeof value !== "string") return null;
  let body = value.trim().replace(/^vrk[-_\s]*/i, "");
  body = body.replace(/[\s-]/g, "").toUpperCase();
  if (!/^[0-9A-F]{64}$/.test(body)) return null;
  return new Uint8Array(Buffer.from(body, "hex"));
}

export function normalizeRecoveryKey(value: unknown): string | null {
  const raw = parseRecoveryKey(value);
  return raw ? formatRecoveryKey(raw) : null;
}

export function isVaultKey(value: unknown): boolean {
  return hasExactLength(value, VAULT_KEY_BYTES);
}

/* ------------------------------------------------------------------ */
/* Sealed box: vault key to an approved runtime                        */
/* ------------------------------------------------------------------ */

export interface SealOptions {
  /** Deterministic test vector only; production always generates one. */
  ephemeralSecretKey?: Uint8Array | string;
}

/**
 * The canonical public key for a raw X25519 secret.
 *
 * The API's broker identity is one of these: the secret comes from outside the
 * database and the native app seals the vault key to the public half.
 */
export async function sealedBoxPublicKey(secretKey: Uint8Array | string): Promise<string> {
  await sodium.ready;
  const secret = optionBytes(secretKey);
  if (secret.length !== VAULT_KEY_BYTES) {
    throw new Error("the sealed-box secret key must be 32 bytes");
  }
  return `x25519:${encode(sodium.crypto_scalarmult_base(secret))}`;
}

/**
 * Seal arbitrary bytes to a recipient public key.
 *
 * `sealVaultKeyForRecipient` is the 32-byte vault-key case of this same
 * construction. Keeping one implementation means the broker's vault-key
 * envelope and the runtime's vault-key envelope can never drift.
 */
export async function sealBytesForRecipient(
  plaintext: Uint8Array,
  recipientPublicKey: string,
  options: SealOptions = {},
): Promise<SealedBoxEnvelope> {
  await sodium.ready;
  if (!(plaintext instanceof Uint8Array) || plaintext.length === 0) {
    throw new Error("there is nothing to seal");
  }
  const recipient = normalizeRuntimePublicKey(recipientPublicKey);
  if (!recipient) throw new Error("the recipient is not a canonical X25519 public key");
  const recipientRaw = new Uint8Array(
    Buffer.from(recipient.slice("x25519:".length), "base64url"),
  );

  // A raw X25519 secret key, not a libsodium seed: `crypto_box_seed_keypair`
  // hashes its seed, which would make the fixed vectors a second KDF.
  const ephemeralSecret = optionBytes(
    options.ephemeralSecretKey ?? sodium.randombytes_buf(VAULT_KEY_BYTES),
  );
  if (ephemeralSecret.length !== VAULT_KEY_BYTES) {
    throw new Error("the ephemeral secret key must be 32 bytes");
  }
  const ephemeralPublic = sodium.crypto_scalarmult_base(ephemeralSecret);
  const nonce = sodium.crypto_generichash(
    sodium.crypto_box_NONCEBYTES,
    concat(ephemeralPublic, recipientRaw),
    null,
  );
  const ciphertext = sodium.crypto_box_easy(plaintext, nonce, recipientRaw, ephemeralSecret);
  return {
    v: 1,
    alg: SEALED_BOX_ALGORITHM,
    ephemeralPublicKey: `x25519:${encode(ephemeralPublic)}`,
    ciphertext: encode(ciphertext),
  };
}

/**
 * Seal the vault key to one runtime public key.
 *
 * This is libsodium's sealed-box construction: an ephemeral X25519 key pair,
 * BLAKE2b-24(ephemeral public key || recipient public key) as the nonce, and
 * crypto_box_easy (X25519 + XSalsa20-Poly1305). The recipient is an approved
 * runtime key from #261; an unapproved or malformed key is refused here before
 * anything is written.
 */
export async function sealVaultKeyForRecipient(
  vaultKey: string,
  recipientPublicKey: string,
  options: SealOptions = {},
): Promise<SealedBoxEnvelope> {
  const key = decode(vaultKey, VAULT_KEY_BYTES);
  if (!key) throw new Error("the vault key is not a 32-byte base64url value");
  return sealBytesForRecipient(key, recipientPublicKey, options);
}

/** Open a sealed envelope to its raw bytes. */
export async function openSealedValue(
  envelope: SealedBoxEnvelope,
  recipientSecretKey: Uint8Array | string,
): Promise<Uint8Array> {
  await sodium.ready;
  if (!isSealedBoxEnvelope(envelope)) throw new Error("the sealed box is malformed");
  const ephemeral = normalizeRuntimePublicKey(envelope.ephemeralPublicKey);
  if (!ephemeral) throw new Error("the sealed box has an invalid ephemeral key");
  const ephemeralRaw = new Uint8Array(
    Buffer.from(ephemeral.slice("x25519:".length), "base64url"),
  );
  const secret = optionBytes(recipientSecretKey);
  if (secret.length !== VAULT_KEY_BYTES) {
    throw new Error("the recipient secret key must be 32 bytes");
  }
  const publicKey = sodium.crypto_scalarmult_base(secret);
  const nonce = sodium.crypto_generichash(
    sodium.crypto_box_NONCEBYTES,
    concat(ephemeralRaw, publicKey),
    null,
  );
  const ciphertext = decodeAny(envelope.ciphertext);
  if (!ciphertext) throw new Error("the sealed box ciphertext is not base64url");
  return new Uint8Array(sodium.crypto_box_open_easy(ciphertext, nonce, ephemeralRaw, secret));
}

/** Open a sealed vault-key envelope; the result is the base64url vault key. */
export async function openSealedVaultKey(
  envelope: SealedBoxEnvelope,
  recipientSecretKey: Uint8Array | string,
): Promise<string> {
  return encode(await openSealedValue(envelope, recipientSecretKey));
}

export function isSealedBoxEnvelope(value: unknown): value is SealedBoxEnvelope {
  if (!value || typeof value !== "object") return false;
  const candidate = value as Partial<SealedBoxEnvelope>;
  if (candidate.v !== 1 || candidate.alg !== SEALED_BOX_ALGORITHM) return false;
  if (!normalizeRuntimePublicKey(candidate.ephemeralPublicKey)) return false;
  return decodeAny(candidate.ciphertext) !== null;
}

function concat(left: Uint8Array, right: Uint8Array): Uint8Array {
  const out = new Uint8Array(left.length + right.length);
  out.set(left, 0);
  out.set(right, left.length);
  return out;
}

/* ------------------------------------------------------------------ */
/* Credential AEAD                                                     */
/* ------------------------------------------------------------------ */

export interface EncryptOptions {
  /** Deterministic test vector only. */
  nonce?: Uint8Array | string;
  aad?: string;
}

/**
 * Encrypt a credential under the vault key.
 *
 * XChaCha20-Poly1305 IETF with the fixed credential AAD. The ciphertext never
 * leaves the native app: only this envelope is uploaded.
 */
export async function encryptHarnessCredential(
  vaultKey: string,
  plaintext: string,
  options: EncryptOptions = {},
): Promise<CredentialCiphertext> {
  await sodium.ready;
  const key = decode(vaultKey, VAULT_KEY_BYTES);
  if (!key) throw new Error("the vault key is not a 32-byte base64url value");
  if (typeof plaintext !== "string" || plaintext.length === 0) {
    throw new Error("a credential cannot be empty");
  }
  if (looksLikeRefreshTokenLogin(plaintext)) throw new Error(REFRESH_TOKEN_REFUSAL);
  const nonce = options.nonce ?? sodium.randombytes_buf(AEAD_NONCE_BYTES);
  const nonceRaw = optionBytes(nonce);
  if (nonceRaw.length !== AEAD_NONCE_BYTES) {
    throw new Error("the nonce must be 24 bytes");
  }
  const aad = new TextEncoder().encode(options.aad ?? CREDENTIAL_AAD);
  const ciphertext = sodium.crypto_aead_xchacha20poly1305_ietf_encrypt(
    new TextEncoder().encode(plaintext),
    aad,
    null,
    nonceRaw,
    key,
  );
  return {
    v: 1,
    alg: CREDENTIAL_AEAD_ALGORITHM,
    nonce: encode(nonceRaw),
    ciphertext: encode(ciphertext),
  };
}

/** Decrypt a credential envelope. #263 consumes this in the runtime. */
export async function decryptHarnessCredential(
  vaultKey: string,
  envelope: CredentialCiphertext,
  aad: string = CREDENTIAL_AAD,
): Promise<string> {
  await sodium.ready;
  const key = decode(vaultKey, VAULT_KEY_BYTES);
  if (!key) throw new Error("the vault key is not a 32-byte base64url value");
  if (!isCredentialCiphertext(envelope)) throw new Error("the credential ciphertext is malformed");
  const nonce = decode(envelope.nonce, AEAD_NONCE_BYTES);
  const ciphertext = decodeAny(envelope.ciphertext);
  if (!nonce || !ciphertext) throw new Error("the credential ciphertext is not base64url");
  const plaintext = sodium.crypto_aead_xchacha20poly1305_ietf_decrypt(
    null,
    ciphertext,
    new TextEncoder().encode(aad),
    nonce,
    key,
  );
  return new TextDecoder().decode(plaintext);
}

export function isCredentialCiphertext(value: unknown): value is CredentialCiphertext {
  if (!value || typeof value !== "object") return false;
  const candidate = value as Partial<CredentialCiphertext>;
  return (
    candidate.v === 1 &&
    candidate.alg === CREDENTIAL_AEAD_ALGORITHM &&
    hasExactLength(candidate.nonce, AEAD_NONCE_BYTES) &&
    decodeAny(candidate.ciphertext) !== null
  );
}

/* ------------------------------------------------------------------ */
/* Recovery                                                            */
/* ------------------------------------------------------------------ */

export interface RecoveryWrapOptions {
  /** Deterministic test vector only. */
  salt?: Uint8Array | string;
  nonce?: Uint8Array | string;
}

function recoveryKeyBytes(recoveryKey: unknown): Uint8Array {
  const raw = parseRecoveryKey(recoveryKey);
  if (!raw) throw new Error("the recovery key is not a valid VRK value");
  return raw;
}

function recoveryKek(recoveryKey: Uint8Array, salt: Uint8Array): Uint8Array {
  const derived = hkdfSync("sha256", recoveryKey, salt, RECOVERY_INFO, VAULT_KEY_BYTES);
  return new Uint8Array(derived);
}

/**
 * Wrap the vault key under the recovery key.
 *
 * The recovery key never leaves the app. The server stores only this wrap, so a
 * backup of the database cannot reveal the vault key without the recovery key.
 */
export async function wrapVaultKeyForRecovery(
  vaultKey: string,
  recoveryKey: string,
  options: RecoveryWrapOptions = {},
): Promise<RecoveryWrap> {
  await sodium.ready;
  const key = decode(vaultKey, VAULT_KEY_BYTES);
  if (!key) throw new Error("the vault key is not a 32-byte base64url value");
  const recovery = recoveryKeyBytes(recoveryKey);
  const salt = options.salt ?? sodium.randombytes_buf(RECOVERY_SALT_BYTES);
  const saltRaw = optionBytes(salt);
  if (saltRaw.length !== RECOVERY_SALT_BYTES) throw new Error("the recovery salt must be 16 bytes");
  const nonce = options.nonce ?? sodium.randombytes_buf(AEAD_NONCE_BYTES);
  const nonceRaw = optionBytes(nonce);
  if (nonceRaw.length !== AEAD_NONCE_BYTES) throw new Error("the nonce must be 24 bytes");
  const kek = recoveryKek(recovery, saltRaw);
  const ciphertext = sodium.crypto_aead_xchacha20poly1305_ietf_encrypt(
    key,
    new TextEncoder().encode(RECOVERY_AAD),
    null,
    nonceRaw,
    kek,
  );
  return {
    v: 1,
    alg: RECOVERY_AEAD_ALGORITHM,
    salt: encode(saltRaw),
    nonce: encode(nonceRaw),
    ciphertext: encode(ciphertext),
  };
}

/** Restore the vault key from the server's recovery wrap and the user's key. */
export async function restoreVaultKey(
  recoveryWrap: RecoveryWrap,
  recoveryKey: string,
): Promise<string> {
  await sodium.ready;
  if (!isRecoveryWrap(recoveryWrap)) throw new Error("the recovery wrap is malformed");
  const recovery = recoveryKeyBytes(recoveryKey);
  const salt = decode(recoveryWrap.salt, RECOVERY_SALT_BYTES);
  const nonce = decode(recoveryWrap.nonce, AEAD_NONCE_BYTES);
  const ciphertext = decodeAny(recoveryWrap.ciphertext);
  if (!salt || !nonce || !ciphertext) throw new Error("the recovery wrap is not base64url");
  try {
    const kek = recoveryKek(recovery, salt);
    const opened = sodium.crypto_aead_xchacha20poly1305_ietf_decrypt(
      null,
      ciphertext,
      new TextEncoder().encode(RECOVERY_AAD),
      nonce,
      kek,
    );
    return encode(opened);
  } catch {
    throw new Error("the recovery key does not open this vault; check the key and try again");
  }
}

export function isRecoveryWrap(value: unknown): value is RecoveryWrap {
  if (!value || typeof value !== "object") return false;
  const candidate = value as Partial<RecoveryWrap>;
  return (
    candidate.v === 1 &&
    candidate.alg === RECOVERY_AEAD_ALGORITHM &&
    hasExactLength(candidate.salt, RECOVERY_SALT_BYTES) &&
    hasExactLength(candidate.nonce, AEAD_NONCE_BYTES) &&
    decodeAny(candidate.ciphertext) !== null
  );
}

/* ------------------------------------------------------------------ */
/* Wire shapes                                                         */
/* ------------------------------------------------------------------ */

/** One wrapped copy of the vault key for an approved runtime or trusted device. */
export interface VaultRecipient {
  kind: "runtime" | "device";
  id: string;
  /** The #261 fingerprint the envelope was sealed to, when known. */
  fingerprint: string | null;
  envelope: SealedBoxEnvelope;
}

export const VaultRecipientSchema = z.object({
  kind: z.enum(["runtime", "device"]),
  id: z.string().min(1),
  fingerprint: z.string().min(1).nullable().optional(),
  envelope: SealedBoxEnvelopeSchema,
});

/** Metadata the API may return; never ciphertext or a key. */
export interface VaultView {
  id: string;
  recoveryWrap: RecoveryWrap;
  recipients: Array<Pick<VaultRecipient, "kind" | "id" | "fingerprint">>;
  createdAt: string;
  updatedAt: string;
}

/* ------------------------------------------------------------------ */
/* Lease delivery and readiness                                        */
/* ------------------------------------------------------------------ */

/**
 * The one credential a lease carries.
 *
 * Only the ciphertext travels on the wire. The vault key that opens it is
 * sealed separately to the runtime's approved public key, so the control plane
 * never sees either plaintext. `envVar` is contract data (see
 * `HARNESS_CREDENTIAL_SPECS`) so the worker and the API cannot disagree about
 * where the harness reads the secret.
 */
export interface LeaseCredential {
  profileId: string;
  kind: HarnessCredentialKind;
  envVar: string;
  ciphertext: CredentialCiphertext;
}

/**
 * One credential the runtime may probe after unwrapping the vault key.
 *
 * This is how a harness becomes ready from the profile rather than from a
 * local login: the runtime decrypts the ciphertext in memory, reports whether
 * it worked, names the profile and discards the plaintext. The lease later
 * carries only ciphertext again, so readiness never becomes a second copy.
 */
export interface HarnessCredentialProbe extends LeaseCredential {
  harnessId: string;
}

/** Where a profile's credential stands for the app's readiness display. */
export type HarnessCredentialStatus = "none" | "ready" | "unreadable" | "unavailable";

export function harnessCredentialStatusLabel(status: HarnessCredentialStatus): string {
  switch (status) {
    case "none":
      return "No credential";
    case "ready":
      return "Credential ready";
    case "unreadable":
      return "Credential cannot be decrypted";
    case "unavailable":
      return "Credential not checked on a runtime";
  }
}
