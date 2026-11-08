import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import path from "node:path";

/**
 * Claude Code credentials, keyed by the config directory they belong to.
 *
 * A machine can hold several Claude logins (`~/.claude`, `~/.claude-work`, …).
 * Reading the wrong one is worse than reading none: it attributes one account's
 * plan and allowance to another, and a run under a profile signs in as the
 * wrong person. macOS stores each config directory under its own keychain
 * service (`Claude Code-credentials-<sha256(configDir)[:8]>`) while the default
 * `~/.claude` keeps the unsuffixed name; other platforms use
 * `<configDir>/.credentials.json`.
 */

const MAX_CREDENTIAL_BYTES = 2 * 1024 * 1024;
const KEYCHAIN_SERVICE = "Claude Code-credentials";

export function claudeDefaultConfigDir(): string {
  return path.join(process.env.HOME ?? process.env.USERPROFILE ?? "", ".claude");
}

function samePath(a: string, b: string): boolean {
  const normalize = (value: string) => {
    const slashed = value.replace(/\\/g, "/").replace(/\/+$/, "");
    return process.platform === "linux" ? slashed : slashed.toLowerCase();
  };
  return normalize(a) === normalize(b);
}

/** Strip trailing separators so `~/.claude/` and `~/.claude` hash identically. */
function normalizeConfigDir(dir: string): string {
  const slashed = dir.replace(/\\/g, "/").replace(/\/+$/, "");
  return slashed || dir;
}

/**
 * The macOS keychain service Claude Code uses for one config directory.
 *
 * Empirically, the default `~/.claude` uses the bare service name and every
 * other directory uses the first eight hex characters of the SHA-256 of the
 * directory path. Reading only the bare service is why a variant account could
 * appear signed out (or, worse, inherit the default account).
 */
export function claudeKeychainService(dir: string): string {
  if (samePath(dir, claudeDefaultConfigDir())) return KEYCHAIN_SERVICE;
  const suffix = createHash("sha256").update(normalizeConfigDir(dir)).digest("hex").slice(0, 8);
  return `${KEYCHAIN_SERVICE}-${suffix}`;
}

function readKeychain(service: string): Promise<string | null> {
  if (process.platform !== "darwin" || process.env.AUTOPILOT_USAGE_KEYCHAIN === "0") {
    return Promise.resolve(null);
  }
  return new Promise<string | null>((resolve) => {
    execFile(
      "security",
      ["find-generic-password", "-s", service, "-w"],
      { timeout: 3000, encoding: "utf8", killSignal: "SIGKILL" },
      (err, stdout) => resolve(err ? null : String(stdout).trim() || null),
    );
  });
}

async function credentialFile(dir: string): Promise<string | null> {
  const file = path.join(dir, ".credentials.json");
  try {
    const info = await stat(file);
    if (!info.isFile() || info.size > MAX_CREDENTIAL_BYTES) return null;
    return await readFile(file, "utf8");
  } catch {
    return null;
  }
}

/**
 * The raw credential JSON for a config directory, from its file or — on macOS,
 * where Claude Code keeps it in the login keychain — from the matching keychain
 * item. Returns null when that directory has never been signed in.
 */
export async function claudeCredentialBlob(dir: string): Promise<string | null> {
  // macOS's keychain is the live store; a leftover `.credentials.json` can be
  // older than the token Claude Code has since refreshed. Prefer the keychain
  // there and fall back to the file only when the item is absent.
  if (process.platform === "darwin") {
    const fromKeychain = await readKeychain(claudeKeychainService(dir));
    if (fromKeychain) return fromKeychain;
  }
  return credentialFile(dir);
}

/**
 * Where Claude Code keeps `.claude.json` for a config directory.
 *
 * The default directory's app state sits beside it (`~/.claude.json`); a custom
 * `CLAUDE_CONFIG_DIR` keeps it inside the directory.
 */
export function claudeAppStateFile(dir: string): string {
  return samePath(dir, claudeDefaultConfigDir()) ? `${dir}.json` : path.join(dir, ".claude.json");
}
