/*
 * Per-runtime cryptographic identity.
 *
 * On first start the worker generates an X25519 key pair. The private half is
 * written to the OS secure store and never leaves this process:
 *
 * - macOS: Keychain (`security`), item service `tech.kadima.autopilot.runtime`.
 * - Linux: libsecret / Secret Service (`secret-tool`). A headless box without
 *   a Secret Service daemon falls back to a mode-600 file, which the worker
 *   states in its log.
 * - Windows: DPAPI (CurrentUser) around the key blob in the per-user app data
 *   directory.
 * - `AUTOPILOT_RUNTIME_KEY_STORE=file` forces the mode-600 file store for
 *   headless CI and tests.
 *
 * Only the public key and the contract's fingerprint are ever sent to the
 * control plane. Nothing in this module puts private key material in a log,
 * error or wire payload.
 */

import { spawn } from "node:child_process";
import { createPrivateKey, createPublicKey, generateKeyPairSync } from "node:crypto";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import {
  RUNTIME_PUBLIC_KEY_PREFIX,
  normalizeRuntimePublicKey,
  runtimeFingerprint,
} from "@autopilot/contracts";

/** Where one runtime's private key lives. */
export interface RuntimeSecretStore {
  /** Short name for the worker log: `keychain`, `libsecret`, `dpapi`, `file`. */
  readonly kind: string;
  /** Human-readable location line for the log; never contains a secret. */
  readonly detail: string;
  read(account: string): Promise<string | null>;
  write(account: string, secret: string): Promise<void>;
}

export type RuntimePlatform = NodeJS.Platform;

export interface RuntimeIdentity {
  runtimeId: string;
  /** Canonical `x25519:<base64url>` public key. */
  publicKey: string;
  /** The contract fingerprint, also printed in the worker log. */
  fingerprint: string;
  /**
   * PKCS#8 DER, base64. Used to derive the public half; never serialized into
   * a request, log or database row.
   */
  privateKey: string;
  /**
   * Raw 32-byte X25519 secret, base64url, for libsodium's sealed-box open.
   * Never serialized into a request, log or database row.
   */
  secretKey: string;
  /** Which store held the private key. */
  store: string;
}

/** The version marker inside a stored identity value. */
const STORED_IDENTITY_PREFIX = "v1:";
const KEYCHAIN_SERVICE = "tech.kadima.autopilot.runtime";

function safeAccount(account: string): string {
  return account.replace(/[^A-Za-z0-9_.-]+/g, "_");
}

function configHome(env: NodeJS.ProcessEnv): string {
  if (env.XDG_CONFIG_HOME?.trim()) return env.XDG_CONFIG_HOME.trim();
  return path.join(os.homedir(), ".config");
}

function appDataHome(env: NodeJS.ProcessEnv): string {
  return env.APPDATA?.trim() || path.join(os.homedir(), "AppData", "Roaming");
}

/** Where the file fallback and DPAPI blobs live. */
export function runtimeIdentityDir(
  env: NodeJS.ProcessEnv = process.env,
  platform: RuntimePlatform = process.platform,
): string {
  if (env.AUTOPILOT_RUNTIME_KEY_DIR?.trim()) return path.resolve(env.AUTOPILOT_RUNTIME_KEY_DIR.trim());
  if (platform === "win32") return path.join(appDataHome(env), "autopilot", "runtime-identity");
  return path.join(configHome(env), "autopilot", "runtime-identity");
}

/** A private key in a mode-600 file: the stated fallback for headless Linux. */
export class FileSecretStore implements RuntimeSecretStore {
  readonly kind = "file";
  readonly detail: string;

  constructor(private dir: string) {
    this.detail = `mode-600 file ${path.join(dir, "<runtime>.key")}`;
  }

  private file(account: string): string {
    return path.join(this.dir, `${safeAccount(account)}.key`);
  }

  async read(account: string): Promise<string | null> {
    try {
      const value = (await readFile(this.file(account), "utf8")).trim();
      return value || null;
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return null;
      throw new Error(`could not read the runtime identity file (${(err as NodeJS.ErrnoException).code ?? "error"})`);
    }
  }

  async write(account: string, secret: string): Promise<void> {
    await mkdir(this.dir, { recursive: true, mode: 0o700 });
    await chmod(this.dir, 0o700).catch(() => undefined);
    const file = this.file(account);
    await writeFile(file, secret, { encoding: "utf8", mode: 0o600 });
    // `mode` only applies on create; enforce it for an existing item too.
    await chmod(file, 0o600);
  }
}

/** Run a short child process, optionally feeding stdin, and capture its text. */
export function run(command: string, args: string[], input?: string): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["pipe", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => (stdout += chunk));
    child.stderr.on("data", (chunk: string) => (stderr += chunk));
    child.on("error", (err) => reject(err));
    child.on("close", (code) => {
      if (code === 0) resolve({ stdout, stderr });
      else {
        const err = new Error(`${command} exited ${code}`) as Error & { stderr?: string; code?: number | null };
        // Keep stderr available for the caller's not-found checks, but never
        // include it in a thrown message that might carry a secret.
        err.stderr = stderr;
        err.code = code;
        reject(err);
      }
    });
    if (input !== undefined) child.stdin.end(input);
    else child.stdin.end();
  });
}

/** macOS Keychain. Failure to unlock/deny is an error, not an insecure fallback. */
export class KeychainSecretStore implements RuntimeSecretStore {
  readonly kind = "keychain";
  readonly detail = "macOS Keychain";

  async read(account: string): Promise<string | null> {
    try {
      const { stdout } = await run("security", [
        "find-generic-password",
        "-s",
        KEYCHAIN_SERVICE,
        "-a",
        account,
        "-w",
      ]);
      return stdout.trim() || null;
    } catch (err) {
      const stderr = String((err as { stderr?: string }).stderr ?? "");
      if (/could not be found|The specified item could not be found/i.test(stderr)) return null;
      throw new Error("could not read the runtime identity from the macOS Keychain");
    }
  }

  async write(account: string, secret: string): Promise<void> {
    try {
      await run("security", [
        "add-generic-password",
        "-U",
        "-s",
        KEYCHAIN_SERVICE,
        "-a",
        account,
        "-w",
        secret,
      ]);
    } catch {
      throw new Error("could not save the runtime identity to the macOS Keychain");
    }
  }
}

/**
 * Linux libsecret / Secret Service.
 *
 * `secret-tool` is the distro-provided helper, so no native addon is needed.
 * When it is missing, the caller falls back to `FileSecretStore`.
 */
export class LibsecretSecretStore implements RuntimeSecretStore {
  readonly kind = "libsecret";
  readonly detail = "libsecret / Secret Service";

  async read(account: string): Promise<string | null> {
    try {
      const { stdout } = await run("secret-tool", [
        "lookup",
        "service",
        KEYCHAIN_SERVICE,
        "account",
        account,
      ]);
      return stdout.trim() || null;
    } catch {
      // No item or no daemon: let a later store (or the file fallback) answer.
      return null;
    }
  }

  async write(account: string, secret: string): Promise<void> {
    await run(
      "secret-tool",
      ["store", "--label", "Autopilot runtime identity", "service", KEYCHAIN_SERVICE, "account", account],
      secret,
    );
  }
}

/** Read through libsecret, save through it, and use the mode-600 file when it fails. */
export class FallbackSecretStore implements RuntimeSecretStore {
  readonly kind: string;
  private usingFile = false;

  constructor(
    private primary: RuntimeSecretStore,
    private fallback: RuntimeSecretStore,
  ) {
    this.kind = primary.kind;
  }

  get detail(): string {
    return this.usingFile
      ? `${this.fallback.detail} (libsecret unavailable; headless fallback)`
      : this.primary.detail;
  }

  async read(account: string): Promise<string | null> {
    const secret = await this.primary.read(account);
    if (secret) return secret;
    const fallback = await this.fallback.read(account);
    if (fallback) this.usingFile = true;
    return fallback;
  }

  async write(account: string, secret: string): Promise<void> {
    try {
      await this.primary.write(account, secret);
      this.usingFile = false;
    } catch {
      await this.fallback.write(account, secret);
      this.usingFile = true;
    }
  }
}

/** Windows DPAPI: the key blob is encrypted for the current user. */
export class DpapiSecretStore implements RuntimeSecretStore {
  readonly kind = "dpapi";
  readonly detail: string;

  constructor(private dir: string) {
    this.detail = `Windows DPAPI (CurrentUser) in ${dir}`;
  }

  private file(account: string): string {
    return path.join(this.dir, `${safeAccount(account)}.dpapi`);
  }

  async read(account: string): Promise<string | null> {
    let blob: string;
    try {
      blob = (await readFile(this.file(account), "utf8")).trim();
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return null;
      throw new Error("could not read the DPAPI-protected runtime identity");
    }
    if (!blob) return null;
    try {
      const { stdout } = await run("powershell.exe", [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$b=[Console]::In.ReadToEnd(); $e=[Convert]::FromBase64String($b.Trim()); $p=[System.Security.Cryptography.ProtectedData]::Unprotect($e,$null,[System.Security.Cryptography.DataProtectionScope]::CurrentUser); [Console]::Out.Write([Convert]::ToBase64String($p))",
      ], blob);
      const secret = Buffer.from(stdout.trim(), "base64").toString("utf8").trim();
      return secret || null;
    } catch {
      throw new Error("could not unprotect the runtime identity with Windows DPAPI");
    }
  }

  async write(account: string, secret: string): Promise<void> {
    await mkdir(this.dir, { recursive: true });
    let blob: string;
    try {
      const { stdout } = await run("powershell.exe", [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$b=[Console]::In.ReadToEnd(); $p=[System.Convert]::FromBase64String($b.Trim()); $e=[System.Security.Cryptography.ProtectedData]::Protect($p,$null,[System.Security.Cryptography.DataProtectionScope]::CurrentUser); [Console]::Out.Write([Convert]::ToBase64String($e))",
      ], Buffer.from(secret, "utf8").toString("base64"));
      blob = stdout.trim();
    } catch {
      throw new Error("could not protect the runtime identity with Windows DPAPI");
    }
    if (!blob) throw new Error("Windows DPAPI returned an empty identity blob");
    await writeFile(this.file(account), blob, { encoding: "utf8", mode: 0o600 });
  }
}

async function hasSecretTool(): Promise<boolean> {
  try {
    await run("secret-tool", ["--version"]);
    return true;
  } catch {
    return false;
  }
}

/** Choose the platform store. Tests inject a store or set the file override. */
export async function runtimeSecretStore(
  env: NodeJS.ProcessEnv = process.env,
  platform: RuntimePlatform = process.platform,
): Promise<RuntimeSecretStore> {
  const forced = env.AUTOPILOT_RUNTIME_KEY_STORE?.trim();
  if (forced === "file") return new FileSecretStore(runtimeIdentityDir(env, platform));
  if (forced && forced !== "auto") {
    throw new Error(`unknown AUTOPILOT_RUNTIME_KEY_STORE=${forced}; use file or auto`);
  }
  if (platform === "darwin") return new KeychainSecretStore();
  if (platform === "win32") return new DpapiSecretStore(runtimeIdentityDir(env, platform));
  if (platform === "linux") {
    const file = new FileSecretStore(runtimeIdentityDir(env, platform));
    return (await hasSecretTool()) ? new FallbackSecretStore(new LibsecretSecretStore(), file) : file;
  }
  return new FileSecretStore(runtimeIdentityDir(env, platform));
}

function rawPublicKey(privateKeyPem: string): string {
  const key = createPrivateKey({ key: Buffer.from(privateKeyPem, "base64"), format: "der", type: "pkcs8" });
  const spki = createPublicKey(key).export({ type: "spki", format: "der" });
  const wire = `${RUNTIME_PUBLIC_KEY_PREFIX}${spki.subarray(spki.length - 32).toString("base64url")}`;
  const normalized = normalizeRuntimePublicKey(wire);
  if (!normalized) throw new Error("generated an X25519 key that the runtime identity contract rejects");
  return normalized;
}

/**
 * The raw X25519 secret key from a PKCS#8 X25519 private key.
 *
 * libsodium's sealed-box open takes the 32 raw bytes; the JWK `d` member is
 * exactly that, while the PKCS#8 DER wraps it in curve metadata. The value is
 * only used to construct the contract's `openSealedVaultKey` argument.
 */
function rawSecretKey(privateKeyPem: string): string {
  const key = createPrivateKey({ key: Buffer.from(privateKeyPem, "base64"), format: "der", type: "pkcs8" });
  const jwk = key.export({ format: "jwk" }) as { kty?: string; d?: string };
  if (jwk.kty !== "OKP" || !jwk.d) {
    throw new Error("the stored runtime identity is not an X25519 private key");
  }
  const raw = Buffer.from(jwk.d, "base64url");
  if (raw.length !== 32) throw new Error("the stored runtime identity has an invalid X25519 secret key");
  return raw.toString("base64url");
}

function decodeStoredIdentity(runtimeId: string, secret: string, store: string): RuntimeIdentity {
  if (!secret.startsWith(STORED_IDENTITY_PREFIX)) {
    throw new Error(`the stored runtime identity for ${runtimeId} in ${store} is not a supported format`);
  }
  const encoded = secret.slice(STORED_IDENTITY_PREFIX.length).trim();
  try {
    const publicKey = rawPublicKey(encoded);
    const fingerprint = runtimeFingerprint(publicKey);
    if (!fingerprint) throw new Error("fingerprint");
    return { runtimeId, publicKey, fingerprint, privateKey: encoded, secretKey: rawSecretKey(encoded), store };
  } catch {
    throw new Error(
      `the stored runtime identity for ${runtimeId} in ${store} is corrupt; remove the item and restart to generate a new key`,
    );
  }
}

function generateIdentity(runtimeId: string, store: string): RuntimeIdentity {
  const { privateKey } = generateKeyPairSync("x25519");
  const encoded = privateKey.export({ type: "pkcs8", format: "der" }).toString("base64");
  const publicKey = rawPublicKey(encoded);
  const fingerprint = runtimeFingerprint(publicKey);
  if (!fingerprint) throw new Error("the contract rejected the generated runtime key");
  return { runtimeId, publicKey, fingerprint, privateKey: encoded, secretKey: rawSecretKey(encoded), store };
}

export interface LoadIdentityOptions {
  /** Injected store, used by tests. */
  store?: RuntimeSecretStore;
  env?: NodeJS.ProcessEnv;
  platform?: RuntimePlatform;
}

/**
 * Load the runtime's key pair, generating and storing one on first start.
 *
 * The private key is only ever read from and written to the selected secure
 * store. The returned object is what the worker needs; callers must not
 * serialize `privateKey`.
 */
export async function loadOrCreateRuntimeIdentity(
  runtimeId: string,
  options: LoadIdentityOptions = {},
): Promise<RuntimeIdentity> {
  const env = options.env ?? process.env;
  const store = options.store ?? (await runtimeSecretStore(env, options.platform ?? process.platform));
  const account = `runtime-identity:${runtimeId}`;
  let stored: string | null;
  try {
    stored = await store.read(account);
  } catch {
    throw new Error(`could not read the runtime identity from ${store.detail}`);
  }
  if (stored) return decodeStoredIdentity(runtimeId, stored, store.detail);
  const identity = generateIdentity(runtimeId, store.detail);
  try {
    await store.write(account, `${STORED_IDENTITY_PREFIX}${identity.privateKey}`);
  } catch {
    throw new Error(`could not save a new runtime identity to ${store.detail}`);
  }
  return identity;
}
