import {
  decryptHarnessCredential,
  openSealedVaultKey,
  type HarnessCredentialProbe,
  type LeaseCredential,
  type SealedBoxEnvelope,
} from "@autopilot/contracts";

/**
 * One decrypted credential for exactly one run.
 *
 * The value lives in this object (and the child process environment) for the
 * duration of the turn. It is never written to a log, event, file, database or
 * another process. Redaction uses [`Redactor`] so every path out of the run
 * goes through the same rule.
 */
export interface RunCredential {
  profileId: string;
  kind: string;
  envVar: string;
  value: string;
}

export interface RuntimeSecret {
  /** Raw X25519 secret, base64url, from the runtime identity. */
  secretKey: string;
}

/**
 * Open the vault key that `hello.ok` sealed to this runtime.
 *
 * A failure is a real configuration failure: the control plane thinks the
 * runtime is approved, but the private key cannot open the wrap (for example
 * after a key change). The caller logs it without any key material.
 */
export async function unsealVaultKey(
  envelope: SealedBoxEnvelope,
  identity: RuntimeSecret,
): Promise<string> {
  try {
    return await openSealedVaultKey(envelope, identity.secretKey);
  } catch {
    throw new Error(
      "this runtime could not unwrap the vault key; its key may have changed. Approve it again and rewrap the vault.",
    );
  }
}

/**
 * Decrypt one lease credential in memory.
 *
 * The message is deliberately stable and actionable: a credential that cannot
 * be opened must fail the run, not fall back to a machine login or another
 * runtime. Rotation is a settings action; the run is not retried here.
 */
export async function decryptLeaseCredential(
  vaultKey: string,
  credential: LeaseCredential,
): Promise<RunCredential> {
  try {
    const value = await decryptHarnessCredential(vaultKey, credential.ciphertext);
    if (!value.trim()) throw new Error("empty credential");
    return {
      profileId: credential.profileId,
      kind: credential.kind,
      envVar: credential.envVar,
      value,
    };
  } catch {
    throw new Error(
      `credential rejected: ${credential.envVar} could not be decrypted for this run. Rotate it in Settings.`,
    );
  }
}

/** Probe-only readiness check: decrypt, report, and drop the plaintext. */
export async function credentialProbeResult(
  vaultKey: string,
  probe: HarnessCredentialProbe,
): Promise<{ profileId: string; ready: boolean; detail?: string }> {
  try {
    await decryptHarnessCredential(vaultKey, probe.ciphertext);
    return { profileId: probe.profileId, ready: true };
  } catch {
    return {
      profileId: probe.profileId,
      ready: false,
      detail: `${probe.envVar} could not be decrypted on this runtime; rewrap the vault for its current key.`,
    };
  }
}

/**
 * Remove a run's credential from any text before it leaves the process.
 *
 * Only exact values are replaced. The credential is opaque and has no useful
 * substrings to preserve in a log; a redacted transcript is better than a
 * clever one that leaks a token.
 */
export function redactSecrets(text: string, secrets: readonly string[]): string {
  let out = text;
  for (const secret of secrets) {
    if (!secret) continue;
    out = out.split(secret).join("[redacted]");
  }
  return out;
}

/** Redact strings anywhere in a forwarded event payload. */
export function redactValue<T>(value: T, secrets: readonly string[], depth = 0): T {
  if (secrets.length === 0 || depth > 8) return value;
  if (typeof value === "string") return redactSecrets(value, secrets) as T;
  if (Array.isArray(value)) return value.map((item) => redactValue(item, secrets, depth + 1)) as T;
  if (value && typeof value === "object" && !(value instanceof Error)) {
    const out: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(value as Record<string, unknown>)) {
      out[key] = redactValue(item, secrets, depth + 1);
    }
    return out as T;
  }
  return value;
}

/** A redactor scoped to one run, so every emitted line uses the same rule. */
export class Redactor {
  private secrets: string[];

  constructor(secrets: readonly string[] = []) {
    this.secrets = secrets.filter((secret) => secret.length > 0);
  }

  get active(): boolean {
    return this.secrets.length > 0;
  }

  add(secret: string): this {
    if (secret && !this.secrets.includes(secret)) this.secrets.push(secret);
    return this;
  }

  text(value: string): string {
    return redactSecrets(value, this.secrets);
  }

  value<T>(value: T): T {
    return redactValue(value, this.secrets);
  }
}

/**
 * Whether a harness failure looks like it refused the credential.
 *
 * This is intentionally narrow: a generic "permission denied" is usually the
 * sandbox or the worktree, not the account. Only auth/provider wording maps to
 * the actionable rotate-in-Settings error.
 */
export function looksLikeCredentialRejection(message: string): boolean {
  const text = message.toLowerCase();
  return [
    "401",
    "403",
    "unauthorized",
    "invalid api key",
    "incorrect api key",
    "invalid_api_key",
    "authentication failed",
    "authentication error",
    "authentication_error",
    "auth failed",
    "not logged in",
    "login required",
    "sign in to",
    "sign-in",
    "token expired",
    "expired token",
    "oauth token",
    "invalid x-api-key",
    "no api key",
    "missing api key",
    "api key is invalid",
    "invalid_grant",
    "credit balance is too low",
  ].some((needle) => text.includes(needle));
}

/** The explicit failure the ticket requires, naming the env var to rotate. */
export function credentialRejectedMessage(harness: string, envVar: string): string {
  return `credential rejected: ${harness} refused ${envVar}. Rotate it in Settings.`;
}
