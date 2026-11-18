import { spawn } from "node:child_process";
import os from "node:os";
import path from "node:path";
import type { DetectedHarness, HarnessInstance, HarnessModel, HarnessModelCatalog, HarnessUsage, HarnessUsageWindow } from "@autopilot/contracts";
import { runClaude } from "./adapter";
import { claudeAmbientConfigDir, claudeAppStateFile, claudeConfigDir, claudeDefaultConfigDir, readClaudeOAuth } from "./claude-credentials";
import { num, readJsonFile, recordOf, text } from "../../workers/runtime-agent/src/util/json";
import { homeDir, samePath } from "../../workers/runtime-agent/src/util/paths";
import { harnessBinary } from "../../workers/runtime-agent/src/harnesses";
import { allowanceOf, bool, emptyUsage, fetchUsageJson, iso, percent, percentWindow, postForHeaders, usageError } from "../../workers/runtime-agent/src/harness-modules/usage-kit";
import { dedupe, emptyHarnessModelCatalog, fromId, modelId, parseProviderModels, type ModelProbeDeps } from "../../workers/runtime-agent/src/harness-modules/model-kit";
import type { UsageCredential, WorkerHarnessModule } from "../../workers/runtime-agent/src/harness-modules/types";

/** Claude Code: its account, plan usage and model list. */

const CLAUDE_USAGE_URL = "https://api.anthropic.com/api/oauth/usage";
/** Claude Code's own model-option endpoint (OAuth or API key), not the public `/v1/models`. */
const CLAUDE_BOOTSTRAP_URL = "https://api.anthropic.com/api/claude_cli/bootstrap";
const CLAUDE_MODELS_URL = "https://api.anthropic.com/v1/models?limit=100";
const CLAUDE_MESSAGES_URL = "https://api.anthropic.com/v1/messages";
/** The cheapest model a subscription token may call, for the rate-limit header probe. */
const CLAUDE_HEADER_PROBE_MODEL = "claude-haiku-4-5";
/** The credential kind of a `claude setup-token` token (see the definition). */
const CLAUDE_OAUTH_TOKEN_KIND = "claude_code_oauth_token";

export function claudePlan(subscription: string | null, tier: string | null): string | null {
  const value = (subscription ?? "").toLowerCase();
  if (value.includes("max")) return "Claude Max";
  if (value.includes("pro")) return "Claude Pro";
  if (value.includes("team")) return "Claude Team";
  if (value.includes("enterprise")) return "Claude Enterprise";
  if (value) return `Claude ${value.charAt(0).toUpperCase()}${value.slice(1)}`;
  if (tier) return `Claude ${tier}`;
  return null;
}

export async function claudeAccount(dir: string): Promise<string | null> {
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

export async function probeClaudeUsage(instance: HarnessInstance): Promise<HarnessUsage> {
  const dir = instance.configPath ?? claudeAmbientConfigDir();
  const credentials = await readClaudeOAuth(dir);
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
    // Claude Code renews the access token itself on its next request.
    if (credentials.refreshable) {
      return { ...emptyUsage("Usage resumes after Claude's next run renews its access token."), ...base };
    }
    return {
      ...emptyUsage("Claude sign-in has expired — run `claude /login` to restore usage.", "error"),
      ...base,
    };
  }

  const result = await fetchClaudeUsage(credentials.accessToken);
  if (result.error) {
    return { ...emptyUsage(usageError("Claude", result), "error"), ...base };
  }
  return parseClaudeUsage(result.body, credentials.subscriptionType, credentials.rateLimitTier);
}

function fetchClaudeUsage(accessToken: string) {
  return fetchUsageJson(CLAUDE_USAGE_URL, {
    Authorization: `Bearer ${accessToken}`,
    "anthropic-beta": "oauth-2025-04-20",
    "anthropic-version": "2023-06-01",
    Accept: "application/json",
  });
}

/** One unified rate-limit window from the `anthropic-ratelimit-unified-<claim>-*` headers. */
function headerWindow(headers: Headers, claim: string, key: string, label: string, seconds: number): HarnessUsageWindow | null {
  const raw = num(headers.get(`anthropic-ratelimit-unified-${claim}-utilization`));
  if (raw === null) return null;
  return {
    key,
    label,
    // The header is a fraction of the window.
    usedPercent: percent(raw * 100),
    resetsAt: iso(headers.get(`anthropic-ratelimit-unified-${claim}-reset`)),
    windowSeconds: seconds,
    remaining: null,
    limit: null,
    unit: null,
  };
}

/** The plan's windows as the API reports them on every subscription request. */
export function parseClaudeRateLimitHeaders(headers: Headers): HarnessUsage | null {
  const windows = [
    headerWindow(headers, "5h", "five_hour", "5-hour window", 18000),
    headerWindow(headers, "7d", "seven_day", "Weekly", 604800),
  ].filter((window): window is HarnessUsageWindow => window !== null);
  if (windows.length === 0) return null;
  return {
    status: "ok",
    allowance: allowanceOf(windows),
    subscription: null,
    plan: null,
    windows,
    stale: false,
    detail: null,
    fetchedAt: new Date().toISOString(),
  };
}

/**
 * A `claude setup-token` token may only make inference requests, so the usage
 * endpoint can refuse it. Every subscription request reports the plan's
 * windows in its headers, so a one-token request reads them instead.
 */
async function probeClaudeRateLimits(accessToken: string): Promise<HarnessUsage | null> {
  const result = await postForHeaders(
    CLAUDE_MESSAGES_URL,
    {
      Authorization: `Bearer ${accessToken}`,
      "anthropic-beta": "oauth-2025-04-20",
      "anthropic-version": "2023-06-01",
    },
    {
      model: CLAUDE_HEADER_PROBE_MODEL,
      max_tokens: 1,
      system: "You are Claude Code, Anthropic's official CLI for Claude.",
      messages: [{ role: "user", content: "." }],
    },
  );
  return result.headers ? parseClaudeRateLimitHeaders(result.headers) : null;
}

/** The allowance of a configured account's `claude setup-token` token. */
export async function probeClaudeCredentialUsage(credential: UsageCredential): Promise<HarnessUsage | null> {
  if (credential.kind !== CLAUDE_OAUTH_TOKEN_KIND) return null;
  const result = await fetchClaudeUsage(credential.value);
  if (!result.error) return parseClaudeUsage(result.body, null, null);
  if (result.status === 401 || result.status === 403) {
    const fromHeaders = await probeClaudeRateLimits(credential.value);
    if (fromHeaders) return fromHeaders;
  }
  return { ...emptyUsage(usageError("Claude", result), "error"), fetchedAt: new Date().toISOString() };
}

/** Claude Code starts slower than a one-shot command: it loads its settings before it answers. */
const CLAUDE_CLI_TIMEOUT_MS = 20_000;

/**
 * A model's name with its version. An older Claude Code names only the family
 * ("Opus") and keeps the version in the description or the resolved model id.
 */
export function claudeModelLabel(label: string, description: string | null, resolvedModel: string | null): string {
  if (/\d/.test(label)) return label;
  if (description?.startsWith(`${label} `)) {
    const version = description.slice(label.length + 1).match(/^\d+(\.\d+)*/);
    if (version) return `${label} ${version[0]}`;
  }
  // `claude-haiku-4-5-20251001`: the family, its version parts, then an optional release date.
  const resolved = resolvedModel?.match(/^claude-([a-z]+)((?:-\d{1,2})+)(?:-\d{8})?$/);
  if (resolved && resolved[1] === label.toLowerCase()) {
    const family = `${resolved[1].charAt(0).toUpperCase()}${resolved[1].slice(1)}`;
    return `${family} ${resolved[2].slice(1).replaceAll("-", ".")}`;
  }
  return label;
}

/** The models Claude Code itself offers for the account it is signed in to, from its `initialize` answer. */
export function parseClaudeCliModels(payload: unknown): HarnessModel[] {
  const rows = recordOf(payload)?.models;
  if (!Array.isArray(rows)) return [];
  const models: HarnessModel[] = [];
  for (const row of rows) {
    const entry = recordOf(row);
    const id = modelId(entry?.value);
    // "default" is whatever the account is configured for, which the picker already offers as the harness default.
    if (!entry || !id || id === "default") continue;
    const description = modelId(entry.description);
    const label = claudeModelLabel(modelId(entry.displayName) ?? id, description, modelId(entry.resolvedModel));
    models.push(fromId(id, label, description ? { description } : {}));
  }
  return dedupe(models);
}

/**
 * Ask Claude Code which models it offers, the way its own SDK does: start it
 * in stream mode and send an `initialize` control request. No prompt is sent,
 * so nothing is spent. Null when it does not answer (an older CLI, a crash).
 */
export function askClaudeCliModels(binary: string, env: NodeJS.ProcessEnv): Promise<unknown> {
  return new Promise((resolve) => {
    let child: ReturnType<typeof spawn>;
    try {
      child = spawn(binary, ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"], {
        // A scratch directory, so no project's settings, hooks or instructions are loaded for a question about the account.
        cwd: os.tmpdir(),
        env: { ...env, NO_COLOR: "1", CI: "1" },
        stdio: ["pipe", "pipe", "ignore"],
      });
    } catch {
      resolve(null);
      return;
    }
    let buffer = "";
    let settled = false;
    const finish = (value: unknown) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      child.kill("SIGKILL");
      resolve(value);
    };
    const timer = setTimeout(() => finish(null), CLAUDE_CLI_TIMEOUT_MS);
    child.on("error", () => finish(null));
    child.on("exit", () => finish(null));
    child.stdout?.on("data", (chunk: Buffer) => {
      buffer += chunk.toString();
      const lines = buffer.split("\n");
      buffer = lines.pop() ?? "";
      for (const line of lines) {
        if (!line.includes('"control_response"')) continue;
        try {
          finish(recordOf(recordOf(JSON.parse(line))?.response)?.response ?? null);
        } catch {
          // Not the answer; keep reading.
        }
      }
    });
    child.stdin?.on("error", () => finish(null));
    child.stdin?.write(`${JSON.stringify({ type: "control_request", request_id: "models", request: { subtype: "initialize" } })}\n`);
  });
}

/** Claude Code caches extra model options in its app-state file. */
export function parseClaudeCachedModels(payload: unknown): HarnessModel[] {
  if (!payload || typeof payload !== "object") return [];
  const root = payload as Record<string, unknown>;
  const models: HarnessModel[] = [];
  for (const key of ["additionalModelOptionsCache", "modelAccessCache"]) {
    const rows = root[key];
    if (!Array.isArray(rows)) continue;
    for (const row of rows) {
      if (typeof row === "string") {
        const id = modelId(row);
        if (id) models.push(fromId(id));
        continue;
      }
      if (!row || typeof row !== "object" || Array.isArray(row)) continue;
      const entry = row as Record<string, unknown>;
      const id = modelId(entry.value ?? entry.id ?? entry.model);
      if (!id) continue;
      const label = modelId(entry.label ?? entry.display_name ?? entry.displayName);
      const description = modelId(entry.description);
      models.push(fromId(id, label ? claudeModelLabel(label, description, id) : id, description ? { description } : {}));
    }
  }
  return dedupe(models);
}

export async function claudeCredentials(
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<{ accessToken: string | null; apiKey: string | null }> {
  const apiKey = process.env.ANTHROPIC_API_KEY?.trim() || null;
  const dir = configPath ? claudeConfigDir(configPath) : claudeAmbientConfigDir();
  const oauth = await ((deps.readClaudeOAuth as typeof readClaudeOAuth | undefined) ?? readClaudeOAuth)(dir);
  return { accessToken: oauth?.accessToken ?? null, apiKey };
}

/** A cached list is usable evidence: show it as stale instead of an empty error. */
export function cachedClaudeCatalog(cached: HarnessModel[], detail: string): HarnessModelCatalog {
  if (cached.length === 0) {
    return emptyHarnessModelCatalog(detail);
  }
  return {
    status: "unavailable",
    models: cached,
    stale: true,
    checkedAt: null,
    detail,
  };
}

export async function probeClaudeModels(
  harness: DetectedHarness,
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<HarnessModelCatalog> {
  const dir = configPath ? claudeConfigDir(configPath) : claudeAmbientConfigDir();
  // Claude Code is the authority on what it offers this account: the same list its own
  // model picker shows. The endpoint below returns only the account's additional
  // options, so it is the fallback for a CLI that does not answer.
  const ask = (deps.claudeCliModels as typeof askClaudeCliModels | undefined) ?? askClaudeCliModels;
  const reported = parseClaudeCliModels(
    await ask(harnessBinary(harness.id, harness.path || harness.id), {
      ...process.env,
      ...(configPath ? { CLAUDE_CONFIG_DIR: dir, ...claudeModule.configEnv?.(dir) } : {}),
    }),
  );
  if (reported.length > 0) {
    return { status: "ok", models: reported, stale: false, checkedAt: new Date().toISOString(), detail: null };
  }
  // The default directory keeps its app state beside it (`~/.claude.json`);
  // variants keep it inside. Looking in the wrong place is why a valid local
  // cache was treated as "not signed in".
  const cached = parseClaudeCachedModels(await deps.readJson(claudeAppStateFile(dir)));
  const credentials = await claudeCredentials(configPath, deps);
  if (!credentials.accessToken && !credentials.apiKey) {
    if (cached.length === 0) {
      return emptyHarnessModelCatalog(
        "Claude is not signed in, so its model list cannot be read. Sign in with `claude /login`, then retry.",
      );
    }
    return {
      status: "ok",
      models: cached,
      stale: true,
      checkedAt: null,
      detail: "Read from Claude's local model cache; refresh after signing in for the live list.",
    };
  }

  const headers: Record<string, string> = {
    Accept: "application/json",
    "Content-Type": "application/json",
    "User-Agent": `claude-code/${harness.version ?? "unknown"}`,
  };
  if (credentials.accessToken) {
    headers.Authorization = `Bearer ${credentials.accessToken}`;
    headers["anthropic-beta"] = "oauth-2025-04-20";
  } else if (credentials.apiKey) {
    headers["x-api-key"] = credentials.apiKey;
  }

  // Claude Code itself lists models from the bootstrap endpoint. The public
  // `/v1/models` API is for API-key console users and rejects a subscription's
  // OAuth token, which surfaced as an OAuth error in the picker.
  let response = await deps.fetchJson(CLAUDE_BOOTSTRAP_URL, headers);
  let models = parseProviderModels(response.body);
  if (response.error && credentials.apiKey && !credentials.accessToken) {
    response = await deps.fetchJson(CLAUDE_MODELS_URL, headers);
    models = parseProviderModels(response.body);
  }
  if (!response.error && models.length > 0) {
    return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
  }

  if (cached.length > 0) {
    return cachedClaudeCatalog(
      cached,
      `Claude's model list could not be refreshed (${response.error ?? "no models returned"}). Showing the last known list, which may be stale.`,
    );
  }
  return {
    status: response.error ? "error" : "unavailable",
    models: [],
    stale: false,
    checkedAt: null,
    detail: response.error
      ? `Claude's model list is unavailable (${response.error}). Run any Claude Code session to refresh the sign-in, then retry.`
      : "Claude returned no models for this sign-in.",
  };
}

export const claudeModule: WorkerHarnessModule = {
  id: "claude",
  adapter: runClaude,
  configEnv(configPath) {
    // The default directory must use the bare keychain item; setting the
    // secure-store override to its absolute path selects a different store.
    return { CLAUDE_SECURESTORAGE_CONFIG_DIR: samePath(configPath, claudeDefaultConfigDir()) ? "" : configPath };
  },
  account: claudeAccount,
  usage: probeClaudeUsage,
  credentialUsage: probeClaudeCredentialUsage,
  models: probeClaudeModels,
};
