import { execFile } from "node:child_process";
import { readFile, stat } from "node:fs/promises";
import path from "node:path";
import {
  type DetectedHarness,
  type HarnessAllowanceKind,
  type HarnessConfigCandidate,
  type HarnessInstance,
  type HarnessUsage,
  type HarnessUsageWindow,
} from "@autopilot/contracts";
import { configLayout } from "./harnesses";

/**
 * Harness accounts and their allowances.
 *
 * The platform already detects *that* a harness is installed. This module goes
 * one level deeper: it finds each identity the harness can run as (Claude Code
 * keeps one config directory per account, for example) and reads the allowance
 * that identity's own sign-in already knows about.
 *
 * Probes are read-only. The only network calls are to the provider's usage
 * endpoint, using the token the harness itself stored; tokens are never logged
 * or returned to the control plane. Nothing here refreshes or rewrites a
 * credential — that is the harness's job, and doing it here would race it.
 */

const PROBE_TIMEOUT_MS = 6000;
const USAGE_CACHE_MS = 5 * 60_000;
const MAX_ACCOUNT_FILE_BYTES = 2 * 1024 * 1024;

const CLAUDE_USAGE_URL = "https://api.anthropic.com/api/oauth/usage";
const CODEX_USAGE_URL = "https://chatgpt.com/backend-api/wham/usage";
const DEEPSEEK_BALANCE_URL = "https://api.deepseek.com/user/balance";

/* ------------------------------------------------------------------ */
/* Small parsing helpers                                               */
/* ------------------------------------------------------------------ */

function recordOf(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function arrayOf(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function num(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim() !== "") {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function bool(value: unknown): boolean {
  return value === true || value === "true";
}

function percent(value: unknown): number | null {
  const n = num(value);
  if (n === null) return null;
  return Math.round(Math.min(100, Math.max(0, n)) * 10) / 10;
}

/** RFC3339 strings and unix seconds/ms are both accepted by the providers. */
function iso(value: unknown): string | null {
  const numeric = num(value);
  if (numeric !== null) {
    const date = new Date(numeric > 1e12 ? numeric : numeric * 1000);
    return Number.isNaN(date.getTime()) ? null : date.toISOString();
  }
  const raw = text(value);
  if (!raw) return null;
  const date = new Date(raw);
  return Number.isNaN(date.getTime()) ? null : date.toISOString();
}

function homeDir(): string {
  return process.env.HOME ?? process.env.USERPROFILE ?? "";
}

function samePath(a: string, b: string): boolean {
  const normalize = (value: string) => {
    const slashed = value.replace(/\\/g, "/").replace(/\/+$/, "");
    return process.platform === "linux" ? slashed : slashed.toLowerCase();
  };
  return normalize(a) === normalize(b);
}

/* ------------------------------------------------------------------ */
/* Usage values                                                        */
/* ------------------------------------------------------------------ */

export function emptyUsage(detail: string, status: HarnessUsage["status"] = "unavailable"): HarnessUsage {
  return {
    status,
    allowance: "unknown",
    subscription: null,
    plan: null,
    windows: [],
    stale: false,
    detail,
    fetchedAt: null,
  };
}

function allowanceOf(windows: HarnessUsageWindow[]): HarnessAllowanceKind {
  const metered = windows.filter((window) => window.usedPercent !== null);
  const short = metered.some(
    (window) => window.windowSeconds !== null && window.windowSeconds > 0 && window.windowSeconds <= 6 * 3600,
  );
  const weekly = metered.some(
    (window) => window.windowSeconds !== null && window.windowSeconds >= 6 * 86400,
  );
  if (short) return "windowed";
  if (weekly) return "weekly";
  if (windows.length > 0) return "total";
  return "unknown";
}

function windowLabel(seconds: number | null): string {
  if (seconds === null) return "Usage window";
  if (seconds === 18000) return "5-hour window";
  if (seconds === 604800) return "Weekly";
  if (seconds === 3600) return "Hourly";
  if (seconds % 86400 === 0) return `${seconds / 86400}-day window`;
  return `${Math.round(seconds / 3600)}-hour window`;
}

function percentWindow(
  key: string,
  label: string,
  value: unknown,
  seconds: number | null,
): HarnessUsageWindow | null {
  const row = recordOf(value);
  if (!row) return null;
  const used = percent(row.utilization ?? row.used_percent ?? row.usedPercent);
  if (used === null) return null;
  return {
    key,
    label,
    usedPercent: used,
    resetsAt: iso(row.resets_at ?? row.resetsAt ?? row.reset_at),
    windowSeconds: num(row.limit_window_seconds ?? row.window_seconds ?? row.windowSeconds) ?? seconds,
    remaining: null,
    limit: null,
    unit: null,
  };
}

function claudePlan(subscription: string | null, tier: string | null): string | null {
  const value = (subscription ?? "").toLowerCase();
  if (value.includes("max")) return "Claude Max";
  if (value.includes("pro")) return "Claude Pro";
  if (value.includes("team")) return "Claude Team";
  if (value.includes("enterprise")) return "Claude Enterprise";
  if (value) return `Claude ${value.charAt(0).toUpperCase()}${value.slice(1)}`;
  if (tier) return `Claude ${tier}`;
  return null;
}

/* ------------------------------------------------------------------ */
/* Claude Code                                                         */
/* ------------------------------------------------------------------ */

interface ClaudeCredentials {
  accessToken: string;
  subscriptionType: string | null;
  rateLimitTier: string | null;
  expiresAt: number | null;
}

async function readJsonFile(file: string): Promise<unknown | null> {
  try {
    const info = await stat(file);
    if (!info.isFile() || info.size > MAX_ACCOUNT_FILE_BYTES) return null;
    return JSON.parse(await readFile(file, "utf8")) as unknown;
  } catch {
    return null;
  }
}

/**
 * macOS keeps Claude Code's OAuth token in the login keychain rather than in
 * the config directory. Reads are best-effort and bounded: an approval prompt
 * cannot be answered by an unattended runtime, so it must time out rather than
 * block the harness scan.
 */
function readClaudeKeychain(): Promise<string | null> {
  if (process.platform !== "darwin" || process.env.AUTOPILOT_USAGE_KEYCHAIN === "0") {
    return Promise.resolve(null);
  }
  return new Promise<string | null>((resolve) => {
    execFile(
      "security",
      ["find-generic-password", "-s", "Claude Code-credentials", "-w"],
      { timeout: 3000, encoding: "utf8", killSignal: "SIGKILL" },
      (err, stdout) => resolve(err ? null : String(stdout).trim() || null),
    );
  });
}

async function claudeCredentials(dir: string): Promise<ClaudeCredentials | null> {
  let raw = await readJsonFile(path.join(dir, ".credentials.json"));
  if (!raw && samePath(dir, path.join(homeDir(), ".claude"))) {
    const fromKeychain = await readClaudeKeychain();
    if (fromKeychain) {
      try {
        raw = JSON.parse(fromKeychain) as unknown;
      } catch {
        raw = null;
      }
    }
  }
  const oauth = recordOf(recordOf(raw)?.claudeAiOauth);
  const accessToken = text(oauth?.accessToken);
  if (!accessToken) return null;
  return {
    accessToken,
    subscriptionType: text(oauth?.subscriptionType),
    rateLimitTier: text(oauth?.rateLimitTier),
    expiresAt: num(oauth?.expiresAt),
  };
}

async function claudeAccount(dir: string): Promise<string | null> {
  const candidates = new Set<string>([path.join(dir, ".claude.json"), `${dir}.json`]);
  // The default config keeps its account metadata next to the directory
  // (~/.claude.json), not inside it. A variant should not inherit that file:
  // it would label the wrong account.
  if (samePath(dir, path.join(homeDir(), ".claude"))) {
    candidates.add(path.join(homeDir(), ".claude.json"));
  }
  for (const file of candidates) {
    const root = recordOf(await readJsonFile(file));
    const account = recordOf(root?.oauthAccount);
    const email = text(account?.emailAddress) ?? text(account?.email);
    if (email) return email;
    const organization = text(account?.organizationName);
    if (organization) return organization;
  }
  return null;
}

export function parseClaudeUsage(
  payload: unknown,
  subscription: string | null,
  tier: string | null,
): HarnessUsage {
  const root = recordOf(payload);
  if (!root) {
    return emptyUsage("Claude's usage endpoint returned an empty response.", "error");
  }

  const windows: HarnessUsageWindow[] = [];
  const known: Array<[string, string, number]> = [
    ["five_hour", "5-hour window", 18000],
    ["seven_day", "Weekly", 604800],
    ["seven_day_oauth_apps", "Weekly · OAuth apps", 604800],
    ["seven_day_opus", "Weekly · Opus", 604800],
    ["seven_day_sonnet", "Weekly · Sonnet", 604800],
    ["seven_day_cowork", "Weekly · Cowork", 604800],
  ];
  for (const [key, label, seconds] of known) {
    const window = percentWindow(key, label, root[key], seconds);
    if (window) windows.push(window);
  }

  const extra = recordOf(root.extra_usage);
  if (extra && (bool(extra.is_enabled) || bool(extra.enabled))) {
    const limit = num(extra.monthly_limit);
    const used = num(extra.used_credits);
    const utilization = percent(extra.utilization);
    if (limit !== null || used !== null || utilization !== null) {
      windows.push({
        key: "extra_usage",
        label: "Extra usage",
        usedPercent: utilization,
        resetsAt: null,
        windowSeconds: null,
        remaining: limit !== null && used !== null ? Math.max(0, Math.round((limit - used) * 100) / 100) : null,
        limit,
        unit: text(extra.currency) ?? "USD",
      });
    }
  }

  return {
    status: "ok",
    allowance: allowanceOf(windows),
    subscription,
    plan: claudePlan(subscription, tier),
    windows,
    stale: false,
    detail: windows.length === 0 ? "The provider returned no active usage windows." : null,
    fetchedAt: new Date().toISOString(),
  };
}

/* ------------------------------------------------------------------ */
/* Codex / ChatGPT                                                     */
/* ------------------------------------------------------------------ */

interface CodexAuth {
  accessToken: string | null;
  accountId: string | null;
  apiKey: string | null;
  account: string | null;
}

function jwtPayload(token: string): Record<string, unknown> | null {
  const part = token.split(".")[1];
  if (!part) return null;
  try {
    const decoded = Buffer.from(part.replace(/-/g, "+").replace(/_/g, "/"), "base64").toString("utf8");
    return recordOf(JSON.parse(decoded));
  } catch {
    return null;
  }
}

async function codexAuth(dir: string): Promise<CodexAuth> {
  const root = recordOf(await readJsonFile(path.join(dir, "auth.json")));
  const tokens = recordOf(root?.tokens);
  const accessToken = text(tokens?.access_token);
  const idToken = text(tokens?.id_token);
  const claims = idToken ? jwtPayload(idToken) : null;
  const profile = recordOf(claims?.["https://api.openai.com/profile"]);
  return {
    accessToken,
    accountId: text(tokens?.account_id),
    apiKey: text(root?.OPENAI_API_KEY),
    account:
      text(claims?.email) ??
      text(claims?.preferred_username) ??
      text(profile?.email) ??
      null,
  };
}

function codexWindow(key: string, value: unknown, fallbackLabel?: string): HarnessUsageWindow | null {
  const row = recordOf(value);
  if (!row) return null;
  const seconds = num(row.limit_window_seconds ?? row.window_seconds ?? row.windowSeconds);
  const used = percent(row.used_percent ?? row.usedPercent ?? row.utilization);
  if (used === null && seconds === null) return null;
  const resetAfter = num(row.reset_after_seconds);
  return {
    key,
    label: seconds !== null ? windowLabel(seconds) : (fallbackLabel ?? "Usage window"),
    usedPercent: used,
    resetsAt:
      iso(row.reset_at ?? row.resets_at) ??
      (resetAfter !== null ? new Date(Date.now() + resetAfter * 1000).toISOString() : null),
    windowSeconds: seconds,
    remaining: null,
    limit: null,
    unit: null,
  };
}

function chatGptPlan(plan: string | null): string | null {
  const value = (plan ?? "").toLowerCase();
  if (!value) return null;
  if (value === "plus") return "ChatGPT Plus";
  if (value === "pro") return "ChatGPT Pro";
  if (value === "team" || value === "business") return "ChatGPT Team";
  if (value === "enterprise") return "ChatGPT Enterprise";
  if (value === "free") return "ChatGPT Free";
  if (value === "go") return "ChatGPT Go";
  if (value === "api") return "OpenAI API";
  return `ChatGPT ${value.charAt(0).toUpperCase()}${value.slice(1)}`;
}

export function parseCodexUsage(payload: unknown, fallbackPlan: string | null = null): HarnessUsage {
  const root = recordOf(payload);
  if (!root) {
    return emptyUsage("Codex's usage endpoint returned an empty response.", "error");
  }

  const plan = text(root.plan_type) ?? fallbackPlan;
  const windows: HarnessUsageWindow[] = [];
  const rate = recordOf(root.rate_limit);
  if (rate) {
    const primary = codexWindow("primary", rate.primary_window);
    if (primary) windows.push(primary);
    const secondary = codexWindow("secondary", rate.secondary_window, "Weekly");
    if (secondary) windows.push(secondary);
  }

  for (const entry of arrayOf(root.additional_rate_limits)) {
    const row = recordOf(entry);
    const limit = recordOf(row?.rate_limit);
    if (!row || !limit) continue;
    const name = text(row.limit_name) ?? text(row.metered_feature) ?? "Additional";
    const window = codexWindow(`additional-${name}`, limit.primary_window, name);
    if (window) windows.push(window);
  }

  let detail: string | null = null;
  const credits = recordOf(root.credits);
  if (credits) {
    if (bool(credits.unlimited)) {
      windows.push({
        key: "credits",
        label: "Credits",
        usedPercent: null,
        resetsAt: null,
        windowSeconds: null,
        remaining: null,
        limit: null,
        unit: "credits",
        unlimited: true,
      });
    } else if (bool(credits.has_credits)) {
      const balance = num(credits.balance);
      if (balance !== null) {
        windows.push({
          key: "credits",
          label: "Credit balance",
          usedPercent: null,
          resetsAt: null,
          windowSeconds: null,
          remaining: balance,
          limit: null,
          unit: "credits",
        });
      }
    } else if (credits.has_credits === false) {
      detail = "No credits remaining.";
    }
  }

  return {
    status: "ok",
    allowance: allowanceOf(windows),
    subscription: plan,
    plan: chatGptPlan(plan),
    windows,
    stale: false,
    detail: windows.length === 0 ? (detail ?? "The provider returned no usage windows.") : detail,
    fetchedAt: new Date().toISOString(),
  };
}

/* ------------------------------------------------------------------ */
/* DeepSeek API (total allowance)                                      */
/* ------------------------------------------------------------------ */

export function parseDeepSeekBalance(payload: unknown): HarnessUsage {
  const root = recordOf(payload);
  if (!root) {
    return emptyUsage("DeepSeek returned an empty balance response.", "error");
  }
  const windows: HarnessUsageWindow[] = [];
  for (const entry of arrayOf(root.balance_infos)) {
    const row = recordOf(entry);
    if (!row) continue;
    const remaining = num(row.total_balance);
    if (remaining === null) continue;
    const currency = text(row.currency) ?? "CNY";
    windows.push({
      key: `balance-${currency}`,
      label: "API balance",
      usedPercent: null,
      resetsAt: null,
      windowSeconds: null,
      remaining,
      limit: null,
      unit: currency,
    });
  }
  return {
    status: "ok",
    allowance: windows.length > 0 ? "total" : "unknown",
    subscription: "api",
    plan: "DeepSeek API",
    windows,
    stale: false,
    detail:
      windows.length === 0
        ? "No API balance is available for this key."
        : bool(root.is_available)
          ? "Pay-as-you-go balance."
          : "This API key is not currently available.",
    fetchedAt: new Date().toISOString(),
  };
}

/* ------------------------------------------------------------------ */
/* HTTP                                                                */
/* ------------------------------------------------------------------ */

interface FetchResult {
  status: number;
  body: unknown;
  retryAfter: string | null;
  error: string | null;
}

async function fetchJson(url: string, headers: Record<string, string>): Promise<FetchResult> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), PROBE_TIMEOUT_MS);
  try {
    const response = await fetch(url, { headers, signal: controller.signal });
    const raw = await response.text();
    let body: unknown = null;
    try {
      body = raw ? (JSON.parse(raw) as unknown) : null;
    } catch {
      body = null;
    }
    if (!response.ok) {
      return {
        status: response.status,
        body,
        retryAfter: response.headers.get("retry-after"),
        error: `HTTP ${response.status}`,
      };
    }
    return { status: response.status, body, retryAfter: null, error: null };
  } catch (err) {
    const aborted = err instanceof Error && err.name === "AbortError";
    return {
      status: 0,
      body: null,
      retryAfter: null,
      error: aborted ? `request timed out after ${PROBE_TIMEOUT_MS}ms` : err instanceof Error ? err.message : String(err),
    };
  } finally {
    clearTimeout(timer);
  }
}

function usageError(name: string, result: FetchResult): string {
  if (result.status === 401 || result.status === 403) {
    return `${name} sign-in is no longer valid — sign in again to restore usage.`;
  }
  if (result.status === 429) {
    return `${name} usage endpoint is rate limited${result.retryAfter ? ` — retry in ${result.retryAfter}s` : ""}.`;
  }
  return `${name} usage is unavailable: ${result.error ?? `HTTP ${result.status}`}.`;
}

/* ------------------------------------------------------------------ */
/* Per-harness probes                                                  */
/* ------------------------------------------------------------------ */

async function probeClaude(instance: HarnessInstance): Promise<HarnessUsage> {
  const dir = instance.configPath ?? path.join(homeDir(), ".claude");
  const credentials = await claudeCredentials(dir);
  if (!credentials) {
    return emptyUsage("No Claude sign-in found — run `claude /login` to enable usage.");
  }

  const plan = claudePlan(credentials.subscriptionType, credentials.rateLimitTier);
  const base = {
    subscription: credentials.subscriptionType,
    plan,
    fetchedAt: new Date().toISOString(),
  };

  if (credentials.expiresAt !== null && credentials.expiresAt > 0 && credentials.expiresAt < Date.now()) {
    return {
      ...emptyUsage("Claude sign-in has expired — run `claude /login` to restore usage.", "error"),
      ...base,
    };
  }

  const result = await fetchJson(CLAUDE_USAGE_URL, {
    Authorization: `Bearer ${credentials.accessToken}`,
    "anthropic-beta": "oauth-2025-04-20",
    "anthropic-version": "2023-06-01",
    Accept: "application/json",
  });
  if (result.error) {
    return { ...emptyUsage(usageError("Claude", result), "error"), ...base };
  }
  return parseClaudeUsage(result.body, credentials.subscriptionType, credentials.rateLimitTier);
}

async function probeCodex(instance: HarnessInstance): Promise<HarnessUsage> {
  const dir = instance.configPath ?? path.join(homeDir(), ".codex");
  const auth = await codexAuth(dir);
  if (!auth.accessToken) {
    if (auth.apiKey) {
      return {
        ...emptyUsage(
          "Codex is signed in with an API key; requests are billed per token and have no subscription allowance.",
        ),
        subscription: "api",
        plan: "OpenAI API",
      };
    }
    return emptyUsage("No Codex sign-in found — run `codex login` to enable usage.");
  }

  const headers: Record<string, string> = {
    Authorization: `Bearer ${auth.accessToken}`,
    Accept: "application/json",
  };
  if (auth.accountId) headers["ChatGPT-Account-Id"] = auth.accountId;

  const result = await fetchJson(CODEX_USAGE_URL, headers);
  if (result.error) {
    return { ...emptyUsage(usageError("Codex", result), "error"), fetchedAt: new Date().toISOString() };
  }
  return parseCodexUsage(result.body);
}

async function probeDeepSeek(): Promise<HarnessUsage> {
  const key = process.env.DEEPSEEK_API_KEY?.trim();
  if (!key) {
    return emptyUsage("DEEPSEEK_API_KEY is not set, so the API balance cannot be read.");
  }
  const result = await fetchJson(DEEPSEEK_BALANCE_URL, {
    Authorization: `Bearer ${key}`,
    Accept: "application/json",
  });
  if (result.error) {
    return { ...emptyUsage(usageError("DeepSeek", result), "error"), fetchedAt: new Date().toISOString() };
  }
  return parseDeepSeekBalance(result.body);
}

async function probeInstance(instance: HarnessInstance): Promise<HarnessUsage> {
  switch (instance.harnessId) {
    case "claude":
      return probeClaude(instance);
    case "codex":
      return probeCodex(instance);
    case "dsh":
      return instance.id.endsWith(":dsh-api") ? probeDeepSeek() : emptyUsage("No usage source for this harness yet.");
    default:
      return emptyUsage("No usage source for this harness yet.");
  }
}

const usageCache = new Map<string, { at: number; usage: HarnessUsage }>();

async function usageFor(instance: HarnessInstance): Promise<HarnessUsage> {
  const cacheKey = `${instance.harnessId}:${instance.configPath ?? instance.id}`;
  const cached = usageCache.get(cacheKey);
  // Successful reads are stable for the provider's cooldown window; a missing
  // sign-in should recover quickly once the user logs in, not in five minutes.
  const ttl = cached?.usage.status === "ok" ? USAGE_CACHE_MS : 60_000;
  if (cached && Date.now() - cached.at < ttl) return cached.usage;

  let usage: HarnessUsage;
  try {
    usage = await probeInstance(instance);
  } catch (err) {
    usage = emptyUsage(
      `Usage probe failed: ${err instanceof Error ? err.message : String(err)}`,
      "error",
    );
  }

  // A failed refresh should keep the last good numbers, clearly marked stale —
  // blanking a meter is worse than showing yesterday's value with a warning.
  if (cached && usage.status !== "ok") {
    usage = { ...cached.usage, stale: true, detail: usage.detail };
  }

  usageCache.set(cacheKey, { at: Date.now(), usage });
  return usage;
}

/* ------------------------------------------------------------------ */
/* Instance discovery                                                  */
/* ------------------------------------------------------------------ */

async function accountFor(harnessId: string, configPath: string | null): Promise<string | null> {
  const dir =
    configPath ??
    (() => {
      const layout = configLayout(harnessId);
      return layout.dirs.length > 0 ? path.join(homeDir(), layout.dirs[0]) : null;
    })();
  if (!dir) return null;
  if (harnessId === "claude") return claudeAccount(dir);
  if (harnessId === "codex") return (await codexAuth(dir)).account;
  return null;
}

function variantName(defaultPath: string | null, configPath: string | null): string {
  if (!configPath) return "Default";
  if (defaultPath && samePath(configPath, defaultPath)) return "Default";
  const base = path.basename(configPath);
  const defaultBase = defaultPath ? path.basename(defaultPath) : "";
  if (defaultBase && base.startsWith(`${defaultBase}-`)) return base.slice(defaultBase.length + 1);
  return base;
}

async function makeInstance(
  runtimeId: string,
  harness: DetectedHarness,
  configPath: string | null,
  defaultPath: string | null,
): Promise<HarnessInstance> {
  return {
    id: `${runtimeId}:${harness.id}:${configPath ?? "default"}`,
    harnessId: harness.id,
    runtimeId,
    name: variantName(defaultPath, configPath),
    account: await accountFor(harness.id, configPath),
    configPath,
    profileId: null,
    usage: emptyUsage("Usage not refreshed yet."),
  };
}

/**
 * One instance per config directory the harness can run as, plus the ambient
 * config when nothing was discovered. Distinguishing these is the whole point:
 * two Claude accounts are two rows, not one row called "Claude Code".
 */
export async function detectInstances(
  harnesses: DetectedHarness[],
  candidates: HarnessConfigCandidate[],
  runtimeId: string,
): Promise<HarnessInstance[]> {
  const instances: HarnessInstance[] = [];

  for (const harness of harnesses) {
    if (!harness.installed) continue;
    const layout = configLayout(harness.id);
    const defaultPath = layout.dirs.length > 0 ? path.join(homeDir(), layout.dirs[0]) : null;
    const dirs = candidates.filter(
      (candidate) => candidate.harnessId === harness.id && candidate.kind === "dir",
    );

    if (dirs.length === 0) {
      if (harness.id === "dsh" && process.env.DEEPSEEK_API_KEY?.trim()) {
        instances.push({
          id: `${runtimeId}:dsh:dsh-api`,
          harnessId: "dsh",
          runtimeId,
          name: "DeepSeek API",
          account: null,
          configPath: null,
          profileId: null,
          usage: emptyUsage("API-key balance not refreshed yet."),
        });
        continue;
      }
      instances.push(await makeInstance(runtimeId, harness, defaultPath, defaultPath));
      continue;
    }

    // A machine may only have variant directories (~/.claude-work) and no
    // default one. The ambient config still exists as a runnable identity, so
    // keep a row for it instead of letting the first variant masquerade as the
    // default in a settings-only profile.
    const hasDefault = dirs.some(
      (candidate) => defaultPath !== null && samePath(candidate.path, defaultPath),
    );
    if (defaultPath !== null && !hasDefault) {
      instances.push(await makeInstance(runtimeId, harness, defaultPath, defaultPath));
    }

    for (const candidate of dirs) {
      instances.push(await makeInstance(runtimeId, harness, candidate.path, defaultPath));
    }
  }

  return instances;
}

export async function attachUsage(instances: HarnessInstance[]): Promise<HarnessInstance[]> {
  return Promise.all(
    instances.map(async (instance) => ({ ...instance, usage: await usageFor(instance) })),
  );
}

/** Change signature that ignores probe timestamps but moves when a meter does. */
export function instanceSignature(instances: HarnessInstance[]): string {
  return instances
    .map((instance) => {
      const windows = instance.usage.windows
        .map(
          (window) =>
            `${window.key}:${window.usedPercent ?? ""}:${window.remaining ?? ""}:${window.limit ?? ""}:` +
            `${window.resetsAt ?? ""}:${window.unlimited ? "unlimited" : ""}`,
        )
        .join(",");
      return [
        instance.id,
        instance.name,
        instance.account ?? "",
        instance.usage.status,
        instance.usage.subscription ?? "",
        instance.usage.plan ?? "",
        instance.usage.allowance,
        instance.usage.stale ? "stale" : "",
        instance.usage.detail ?? "",
        windows,
      ].join(":");
    })
    .sort()
    .join("|");
}
