import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import { userInfo } from "node:os";
import path from "node:path";
import { num, recordOf, text } from "../../workers/runtime-agent/src/util/json";
import { homeDir, samePath } from "../../workers/runtime-agent/src/util/paths";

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
  return path.join(homeDir(), ".claude");
}

/**
 * The config directory whose sign-in the runtime itself runs under.
 *
 * Claude Code reads credentials from `CLAUDE_SECURESTORAGE_CONFIG_DIR` first
 * and only then derives the store from `CLAUDE_CONFIG_DIR`; a runtime launched
 * with either variable set is signed in as that directory's account. Falling
 * back to the literal `~/.claude` would silently probe a different login.
 */
export function claudeAmbientConfigDir(): string {
  // An empty override is meaningful: it pins the default credential store even
  // when CLAUDE_CONFIG_DIR points somewhere else.
  const secure = process.env.CLAUDE_SECURESTORAGE_CONFIG_DIR;
  if (secure !== undefined) return secure ? path.resolve(secure) : claudeDefaultConfigDir();
  const configured = process.env.CLAUDE_CONFIG_DIR;
  if (configured) return path.resolve(configured);
  return claudeDefaultConfigDir();
}

/**
 * The two config variables a Claude run needs.
 *
 * `CLAUDE_CONFIG_DIR` is the per-run snapshot whose settings apply to the run;
 * `CLAUDE_SECURESTORAGE_CONFIG_DIR` is the account whose sign-in (keychain on
 * macOS, `.credentials.json` elsewhere) the run must use. Keeping them
 * separate is what makes an imported profile run as the account it came from.
 * The default directory must be expressed as an empty override, because
 * naming it explicitly selects a different, empty credential store.
 */
export function claudeRunConfigEnv(
  configDir: string,
  credentialSource: string,
): { CLAUDE_CONFIG_DIR: string; CLAUDE_SECURESTORAGE_CONFIG_DIR: string } {
  return {
    CLAUDE_CONFIG_DIR: configDir,
    CLAUDE_SECURESTORAGE_CONFIG_DIR: samePath(credentialSource, claudeDefaultConfigDir())
      ? ""
      : credentialSource,
  };
}

/**
 * A profile's `sourcePath` is usually a config directory, but importing a
 * single `.claude.json` is allowed too. Credential and app-state lookups are
 * directory-scoped, so a file path has to resolve to its parent instead of
 * being treated as a directory (which produced `…/.claude.json/.claude.json`).
 */
export function claudeConfigDir(pathOrFile: string): string {
  const base = path.basename(pathOrFile);
  const parent = path.dirname(pathOrFile);
  const looksLikeFile =
    base === ".claude.json" ||
    base.startsWith(".claude.json.") ||
    base === ".credentials.json";
  if (!looksLikeFile) return pathOrFile;
  // The default profile's app state is `~/.claude.json`, beside `~/.claude`;
  // its credentials still belong to the default directory, not to `~`.
  if (base === ".claude.json" && samePath(parent, homeDir())) return claudeDefaultConfigDir();
  return parent;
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
  const suffix = createHash("sha256")
    .update(normalizeConfigDir(dir).normalize("NFC"))
    .digest("hex")
    .slice(0, 8);
  return `${KEYCHAIN_SERVICE}-${suffix}`;
}

function findGenericPassword(service: string, account: string | null): Promise<string | null> {
  const args = ["find-generic-password", "-s", service, ...(account ? ["-a", account] : []), "-w"];
  return new Promise<string | null>((resolve) => {
    execFile("security", args, { timeout: 3000, encoding: "utf8", killSignal: "SIGKILL" }, (err, stdout) =>
      resolve(err ? null : String(stdout).trim() || null),
    );
  });
}

function hasClaudeLogin(blob: string): boolean {
  try {
    const oauth = (JSON.parse(blob) as { claudeAiOauth?: { accessToken?: unknown; refreshToken?: unknown } })
      .claudeAiOauth;
    const filled = (value: unknown) => typeof value === "string" && value.trim().length > 0;
    return filled(oauth?.accessToken) || filled(oauth?.refreshToken);
  } catch {
    return false;
  }
}

/**
 * The candidate that carries a Claude login, else the first one found.
 *
 * One service can hold several keychain items (Claude Code writes MCP OAuth
 * tokens under the same service name), and an unqualified lookup returns
 * whichever matches first.
 */
export function pickClaudeCredentialBlob(candidates: Array<string | null>): string | null {
  const present = candidates.filter((blob): blob is string => Boolean(blob));
  return present.find(hasClaudeLogin) ?? present[0] ?? null;
}

async function readKeychain(service: string): Promise<string | null> {
  if (process.platform !== "darwin" || process.env.AUTOPILOT_USAGE_KEYCHAIN === "0") return null;
  const account = process.env.USER || userInfo().username;
  const byAccount = await findGenericPassword(service, account);
  if (byAccount && hasClaudeLogin(byAccount)) return byAccount;
  return pickClaudeCredentialBlob([byAccount, await findGenericPassword(service, null)]);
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

export interface ClaudeOAuth {
  accessToken: string;
  /** A refresh token is stored, so Claude Code can renew an expired access token itself. */
  refreshable: boolean;
  subscriptionType: string | null;
  rateLimitTier: string | null;
  expiresAt: number | null;
}

/**
 * The OAuth sign-in stored for exactly this config directory, or null when it
 * holds no access token. Never falls back to the default account: a variant
 * must not inherit it.
 */
export async function readClaudeOAuth(dir: string): Promise<ClaudeOAuth | null> {
  const serialized = await claudeCredentialBlob(dir);
  if (!serialized) return null;
  let raw: unknown = null;
  try {
    raw = JSON.parse(serialized) as unknown;
  } catch {
    raw = null;
  }
  const oauth = recordOf(recordOf(raw)?.claudeAiOauth);
  const accessToken = text(oauth?.accessToken);
  if (!accessToken) return null;
  return {
    accessToken,
    refreshable: Boolean(text(oauth?.refreshToken)),
    subscriptionType: text(oauth?.subscriptionType),
    rateLimitTier: text(oauth?.rateLimitTier),
    expiresAt: num(oauth?.expiresAt),
  };
}
