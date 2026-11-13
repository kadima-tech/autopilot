import { execFile } from "node:child_process";
import path from "node:path";
import {
  emptyHarnessModelCatalog,
  type DetectedHarness,
  type HarnessInstance,
  type HarnessModel,
  type HarnessModelCatalog,
} from "@autopilot/contracts";
import {
  readClaudeOAuth,
  claudeAmbientConfigDir,
  claudeAppStateFile,
  claudeConfigDir,
  claudeDefaultConfigDir,
} from "./claude-credentials";
import { readCodexAuth, type CodexAuth } from "./codex-credentials";
import { harnessBinary } from "./harnesses";
import { recordVerifiedBinaries } from "./harnesses";
import { fetchJson, type FetchJsonResult } from "./util/http";
import { readJsonFile } from "./util/json";
import { samePath } from "./util/paths";

/**
 * Live model discovery.
 *
 * A harness's supported set changes with its CLI release and the signed-in
 * plan, so it cannot be a compiled list. This module asks the harness itself —
 * or, where the CLI has no `models` command, the provider endpoint that the
 * harness's *existing* credential already authorises — and caches the answer
 * with a real `checkedAt`.
 *
 * Probes are read-only and never start an agent session. Credentials are only
 * used as request headers; they are never logged, returned or copied into a
 * catalog. Any error detail that could contain a token is redacted before it
 * reaches the control plane.
 */

const PROBE_TIMEOUT_MS = 8000;
const CACHE_TTL_MS = 5 * 60_000;
const MAX_OUTPUT_BYTES = 256 * 1024;
const MAX_MODELS = 300;

const ANSI = /\u001b\[[0-9;]*m/g;

interface CommandResult {
  code: number;
  stdout: string;
  stderr: string;
}

type JsonResult = Pick<FetchJsonResult, "status" | "body" | "error">;

export interface ModelProbeDeps {
  run: (binary: string, args: string[], env: NodeJS.ProcessEnv) => Promise<CommandResult>;
  fetchJson: (url: string, headers: Record<string, string>) => Promise<JsonResult>;
  readJson: (file: string) => Promise<unknown>;
  readClaudeOAuth: typeof readClaudeOAuth;
  readCodexAuth: typeof readCodexAuth;
}

function runCommand(binary: string, args: string[], env: NodeJS.ProcessEnv): Promise<CommandResult> {
  return new Promise((resolve) => {
    execFile(
      binary,
      args,
      {
        timeout: PROBE_TIMEOUT_MS,
        killSignal: "SIGKILL",
        maxBuffer: MAX_OUTPUT_BYTES,
        env: { ...env, NO_COLOR: "1", CI: "1" },
      },
      (err, stdout, stderr) => {
        const code = err ? Number((err as NodeJS.ErrnoException & { code?: number }).code ?? 1) : 0;
        resolve({
          code: Number.isNaN(code) ? 1 : code,
          stdout: String(stdout ?? ""),
          stderr: String(stderr ?? ""),
        });
      },
    );
  });
}

const DEFAULT_DEPS: ModelProbeDeps = {
  run: runCommand,
  fetchJson: (url, headers) => fetchJson(url, headers, { timeoutMs: PROBE_TIMEOUT_MS, sanitizeNetworkErrors: true }),
  readJson: readJsonFile,
  readClaudeOAuth,
  readCodexAuth,
};

/** Claude Code's own model-option endpoint (OAuth or API key), not the public `/v1/models`. */
const CLAUDE_BOOTSTRAP_URL = "https://api.anthropic.com/api/claude_cli/bootstrap";
const CLAUDE_MODELS_URL = "https://api.anthropic.com/v1/models?limit=100";

/* ------------------------------------------------------------------ */
/* Parsing                                                             */
/* ------------------------------------------------------------------ */

function cleanLines(text: string): string[] {
  return text
    .replace(ANSI, "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

function modelId(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const id = value.trim().replace(/^["']|["']$/g, "");
  if (!id || id.length > 240) return null;
  if (/^(available models|default model|models|name|id)[:.]?$/i.test(id)) return null;
  return id;
}

function dedupe(models: HarnessModel[]): HarnessModel[] {
  const seen = new Set<string>();
  const result: HarnessModel[] = [];
  for (const model of models) {
    if (seen.has(model.id)) continue;
    seen.add(model.id);
    result.push(model);
    if (result.length >= MAX_MODELS) break;
  }
  return result;
}

function fromId(id: string, label?: string, extra: Partial<HarnessModel> = {}): HarnessModel {
  return { id, label: label?.trim() || id, ...extra };
}

function stripBullet(line: string): string {
  return line.replace(/^([*•]|[-–—])\s+/, "").trim();
}

/**
 * `opencode models` prints one `provider/model` per line. Metadata lines are
 * ignored rather than turned into fake models.
 */
export function parseOpencodeModels(text: string): HarnessModel[] {
  const models: HarnessModel[] = [];
  for (const raw of cleanLines(text)) {
    const line = stripBullet(raw);
    const match = /^([A-Za-z0-9_.-]+\/[A-Za-z0-9_.:/@+-]+)$/.exec(line);
    if (match) models.push(fromId(match[1]));
  }
  return dedupe(models);
}

/**
 * `grok models` prints a "Default model:" line and a bulleted list. The list is
 * the catalog; the default marker remains presentation metadata.
 */
export function parseGrokModels(text: string): HarnessModel[] {
  const lines = cleanLines(text);
  const defaultId = lines
    .map((line) => /^default model:\s*(\S+)/i.exec(line)?.[1] ?? null)
    .find(Boolean);
  const models: HarnessModel[] = [];
  for (const raw of lines) {
    if (/^default model:/i.test(raw)) continue;
    if (!/^([*•]|[-–—])\s+/.test(raw)) continue;
    const line = stripBullet(raw);
    if (!line || /^(available models|models)[:.]?$/i.test(line)) continue;
    const isDefault = /\(default\)$/i.test(line) || line === defaultId;
    const id = modelId(line.replace(/\s*\(default\)$/i, ""));
    if (id) models.push(fromId(id, id, isDefault ? { default: true } : {}));
  }
  return dedupe(models);
}

/**
 * Antigravity's `agy models` has evolved between releases. Accept both a
 * bulleted list and the bare-id form, while refusing prose headings.
 */
export function parseAntigravityModels(text: string): HarnessModel[] {
  const models: HarnessModel[] = [];
  for (const raw of cleanLines(text)) {
    if (/^(available models|models)[:.]?$/i.test(raw)) continue;
    if (/^default model:/i.test(raw)) continue;
    const line = /^([*•]|[-–—])\s+/.test(raw) ? stripBullet(raw) : raw;
    if (!line || /\s{2,}/.test(line) || /^[a-z ]+:$/i.test(line)) continue;
    const first = line.split(/\s+/)[0]?.replace(/\(default\)$/i, "");
    const id = modelId(first);
    if (!id || !/^[A-Za-z0-9][A-Za-z0-9_.:/@+-]*$/.test(id)) continue;
    models.push(fromId(id, id, /\(default\)/i.test(line) ? { default: true } : {}));
  }
  return dedupe(models);
}

/** Provider model endpoints differ only in wrapper key; normalise all of them. */
export function parseProviderModels(payload: unknown): HarnessModel[] {
  if (!payload || typeof payload !== "object") return [];
  const root = payload as Record<string, unknown>;
  // `additional_model_options` is what Claude Code's bootstrap endpoint
  // returns; the rest are the provider APIs and Codex's `debug models`.
  const rows = [
    root.data,
    root.models,
    root.items,
    root.results,
    root.additional_model_options,
  ].find(Array.isArray);
  if (!Array.isArray(rows)) return [];
  const models: HarnessModel[] = [];
  for (const row of rows) {
    if (typeof row === "string") {
      const id = modelId(row);
      if (id) models.push(fromId(id));
      continue;
    }
    if (!row || typeof row !== "object" || Array.isArray(row)) continue;
    const entry = row as Record<string, unknown>;
    // A disabled Claude model option is intentionally not usable, and a model
    // hidden from Codex's own picker is not a choice the user should see.
    if (
      entry.disabled === true ||
      (typeof entry.disabled_reason === "string" && entry.disabled_reason.trim() !== "") ||
      (typeof entry.visibility === "string" && entry.visibility.toLowerCase() === "hide")
    ) {
      continue;
    }
    const id = modelId(entry.id ?? entry.model ?? entry.value ?? entry.slug ?? entry.name);
    if (!id) continue;
    const label = modelId(entry.display_name ?? entry.displayName ?? entry.label ?? entry.name);
    const description = modelId(entry.description ?? entry.summary);
    models.push(
      fromId(id, label ?? id, {
        ...(description ? { description } : {}),
        ...(entry.is_default === true ? { default: true } : {}),
      }),
    );
  }
  return dedupe(models);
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
      models.push(fromId(id, label ?? id, description ? { description } : {}));
    }
  }
  return dedupe(models);
}

/* ------------------------------------------------------------------ */
/* Probes                                                              */
/* ------------------------------------------------------------------ */

const CLI_MODELS: Record<string, { args: string[]; parse: (text: string) => HarnessModel[] }> = {
  opencode: { args: ["models"], parse: parseOpencodeModels },
  grok: { args: ["models"], parse: parseGrokModels },
  antigravity: { args: ["models"], parse: parseAntigravityModels },
};

function envFor(harnessId: string, configPath: string | null): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...process.env };
  if (!configPath) return env;
  if (harnessId === "claude") {
    env.CLAUDE_CONFIG_DIR = configPath;
    // The default directory must use the bare keychain item; setting the
    // secure-store override to its absolute path selects a different store.
    env.CLAUDE_SECURESTORAGE_CONFIG_DIR = samePath(configPath, claudeDefaultConfigDir())
      ? ""
      : configPath;
  }
  if (harnessId === "codex") env.CODEX_HOME = configPath;
  if (harnessId === "opencode") env.XDG_CONFIG_HOME = path.dirname(configPath);
  return env;
}

function sanitizeDetail(text: string, fallback: string): string {
  const first = text
    .replace(ANSI, "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean);
  if (!first) return fallback;
  const redacted = first
    // JWT-shaped and long bearer-like values.
    .replace(/\b[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{8,}\b/g, "[redacted]")
    .replace(/\b(sk|pk|api|key|token|secret)[-_][A-Za-z0-9_-]{8,}\b/gi, "[redacted]")
    .replace(/((?:api[_-]?key|access[_-]?token|refresh[_-]?token|authorization|bearer|secret)\s*[:=]\s*)\S+/gi, "$1[redacted]");
  const safe = redacted.length > 240 ? `${redacted.slice(0, 237)}…` : redacted;
  // Provider errors often contain a URL or a credential hint; keep the message
  // readable but never let an opaque value through.
  return safe || fallback;
}

function parseJsonOutput(text: string): unknown {
  const trimmed = text.trim();
  if (!trimmed) return null;
  try {
    return JSON.parse(trimmed) as unknown;
  } catch {
    // Harnesses sometimes print a diagnostic before the JSON payload.
    const start = trimmed.indexOf("{");
    const end = trimmed.lastIndexOf("}");
    if (start < 0 || end <= start) return null;
    try {
      return JSON.parse(trimmed.slice(start, end + 1)) as unknown;
    } catch {
      return null;
    }
  }
}

async function claudeCredentials(
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<{ accessToken: string | null; apiKey: string | null }> {
  const apiKey = process.env.ANTHROPIC_API_KEY?.trim() || null;
  const dir = configPath ? claudeConfigDir(configPath) : claudeAmbientConfigDir();
  const oauth = await deps.readClaudeOAuth(dir);
  return { accessToken: oauth?.accessToken ?? null, apiKey };
}

function codexCredentials(configPath: string | null, deps: ModelProbeDeps): Promise<CodexAuth> {
  const dir = configPath || path.join(process.env.HOME ?? "", ".codex");
  return deps.readCodexAuth(dir, { readJson: deps.readJson, envApiKeyFallback: true });
}

/** A cached list is usable evidence: show it as stale instead of an empty error. */
function cachedClaudeCatalog(cached: HarnessModel[], detail: string): HarnessModelCatalog {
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

async function probeClaude(
  harness: DetectedHarness,
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<HarnessModelCatalog> {
  const dir = configPath ? claudeConfigDir(configPath) : claudeAmbientConfigDir();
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

async function probeCodex(
  harness: DetectedHarness,
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<HarnessModelCatalog> {
  // `codex debug models` is the CLI's own catalog command: it reads the same
  // CODEX_HOME sign-in a run uses, refreshes that login when needed, and emits
  // the provider's model catalog as JSON.
  const binary = harnessBinary("codex", harness.path || "codex");
  const cli = await deps.run(binary, ["debug", "models"], envFor("codex", configPath));
  if (cli.code === 0) {
    const models = parseProviderModels(parseJsonOutput(cli.stdout));
    if (models.length > 0) {
      return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
    }
  }

  const credentials = await codexCredentials(configPath, deps);
  if (!credentials.accessToken && !credentials.apiKey) {
    return emptyHarnessModelCatalog(
      "Codex is not signed in, so its model list cannot be read. Sign in with `codex login`, then retry.",
    );
  }

  if (credentials.accessToken) {
    const headers: Record<string, string> = {
      Authorization: `Bearer ${credentials.accessToken}`,
      Accept: "application/json",
    };
    if (credentials.accountId) headers["ChatGPT-Account-Id"] = credentials.accountId;
    const version = encodeURIComponent(harness.version ?? "0.0.0");
    const response = await deps.fetchJson(
      `https://chatgpt.com/backend-api/codex/models?client_version=${version}`,
      headers,
    );
    const models = parseProviderModels(response.body);
    if (!response.error && models.length > 0) {
      return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
    }
  }

  if (credentials.apiKey) {
    const response = await deps.fetchJson("https://api.openai.com/v1/models", {
      Authorization: `Bearer ${credentials.apiKey}`,
      Accept: "application/json",
    });
    const models = parseProviderModels(response.body);
    if (!response.error && models.length > 0) {
      return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
    }
  }

  const cliDetail =
    cli.code === 0
      ? "Codex returned no models."
      : sanitizeDetail(
          cli.stderr || cli.stdout,
          `Codex's model command failed (exit ${cli.code}).`,
        );
  return {
    status: "error",
    models: [],
    stale: false,
    checkedAt: null,
    detail: `${cliDetail} Retry, or run \`codex login\` if the sign-in expired.`,
  };
}

async function probeDeepSeek(deps: ModelProbeDeps): Promise<HarnessModelCatalog> {
  const key = process.env.DEEPSEEK_API_KEY?.trim();
  if (!key) {
    return emptyHarnessModelCatalog(
      "DeepSeek has no sign-in that exposes a model list. Set DEEPSEEK_API_KEY on the runtime, then retry.",
    );
  }
  const response = await deps.fetchJson("https://api.deepseek.com/models", {
    Authorization: `Bearer ${key}`,
    Accept: "application/json",
  });
  const models = parseProviderModels(response.body);
  if (response.error || models.length === 0) {
    return {
      status: response.error ? "error" : "unavailable",
      models: [],
      stale: false,
      checkedAt: null,
      detail: response.error
        ? `DeepSeek's model endpoint is unavailable (${response.error}). Retry.`
        : "DeepSeek returned no models for this key.",
    };
  }
  return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
}

async function probe(
  harness: DetectedHarness,
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<HarnessModelCatalog> {
  const cli = CLI_MODELS[harness.id];
  if (cli) {
    const binary = harnessBinary(harness.id, harness.path || harness.id);
    const result = await deps.run(binary, cli.args, envFor(harness.id, configPath));
    const models = result.code === 0 ? cli.parse(result.stdout) : [];
    if (models.length > 0) {
      return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
    }
    const detail = sanitizeDetail(
      result.stderr || result.stdout,
      result.code === 0
        ? `${harness.name} returned no models.`
        : `${harness.name} could not list models (exit ${result.code}).`,
    );
    return {
      status: "error",
      models: [],
      stale: false,
      checkedAt: null,
      detail: `${harness.name}'s model command failed: ${detail}`,
    };
  }

  if (harness.id === "claude") return probeClaude(harness, configPath, deps);
  if (harness.id === "codex") return probeCodex(harness, configPath, deps);
  if (harness.id === "dsh") return probeDeepSeek(deps);
  return emptyHarnessModelCatalog(
    `${harness.name} does not expose a model list to this runtime yet. You can still use its default, and retry once its CLI adds discovery.`,
  );
}

/* ------------------------------------------------------------------ */
/* Catalog assembly and cache                                          */
/* ------------------------------------------------------------------ */

const cache = new Map<string, { at: number; catalog: HarnessModelCatalog }>();

function cacheKey(harnessId: string, configPath: string | null): string {
  return `${harnessId}:${configPath ?? ""}`;
}

/**
 * Every config directory that can answer for a harness, most likely first.
 *
 * A machine often has several Claude accounts (`~/.claude`, `~/.claude-work`).
 * Model availability is account-specific, so a failed ambient probe must not
 * hide a working variant's list (and vice versa). `null` means the ambient
 * config when the runtime did not report instances.
 */
function configPathsFor(harnessId: string, instances: HarnessInstance[]): Array<string | null> {
  const paths: Array<string | null> = [];
  const seen = new Set<string>();
  for (const instance of instances) {
    if (instance.harnessId !== harnessId) continue;
    const key = instance.configPath ?? "\u0000ambient";
    if (seen.has(key)) continue;
    seen.add(key);
    paths.push(instance.configPath ?? null);
  }
  return paths.length > 0 ? paths : [null];
}

/**
 * Probe the instances in order, keeping the first live list. A cached list
 * (an account that is not signed in but once was) is only a fallback: it
 * must not hide a signed-in account's live list further down.
 */
async function discoverCatalogForInstances(
  harness: DetectedHarness,
  paths: Array<string | null>,
  options: { force?: boolean; deps?: Partial<ModelProbeDeps> } = {},
): Promise<HarnessModelCatalog> {
  let fallback: HarnessModelCatalog | null = null;
  const rank = (catalog: HarnessModelCatalog) =>
    (catalog.status === "ok" ? 2 : 0) + (catalog.models.length > 0 ? 1 : 0);
  for (const configPath of paths) {
    const catalog = await discoverModelCatalog(harness, configPath, options);
    if (catalog.status === "ok" && !catalog.stale) return catalog;
    if (!fallback || rank(catalog) > rank(fallback)) fallback = catalog;
  }
  return fallback ?? emptyHarnessModelCatalog(`No model list was reported for ${harness.name}.`);
}

export async function discoverModelCatalog(
  harness: DetectedHarness,
  configPath: string | null,
  options: { force?: boolean; deps?: Partial<ModelProbeDeps> } = {},
): Promise<HarnessModelCatalog> {
  const deps: ModelProbeDeps = { ...DEFAULT_DEPS, ...options.deps };
  const key = cacheKey(harness.id, configPath);
  const cached = cache.get(key);
  if (!options.force && cached && Date.now() - cached.at < CACHE_TTL_MS) return cached.catalog;

  let catalog: HarnessModelCatalog;
  try {
    catalog = await probe(harness, configPath, deps);
  } catch (err) {
    catalog = {
      status: "error",
      models: [],
      stale: false,
      checkedAt: null,
      detail: `${harness.name}'s model list could not be read: ${sanitizeDetail(
        err instanceof Error ? err.message : String(err),
        "unexpected discovery failure",
      )}`,
    };
  }

  // A failed refresh keeps the last known good list, clearly marked stale. An
  // empty or fabricated list would silently invalidate every saved choice.
  if (catalog.status !== "ok" && cached && cached.catalog.models.length > 0) {
    catalog = {
      ...cached.catalog,
      status: catalog.status,
      stale: true,
      detail: `${catalog.detail ?? "The model list could not be refreshed."} Showing the last known list, which may be stale.`,
    };
  }

  if (catalog.status === "ok") cache.set(key, { at: Date.now(), catalog });
  else if (cached) cache.set(key, { at: cached.at, catalog });
  return catalog;
}

export interface ModelCatalogScan {
  harnesses: DetectedHarness[];
  catalogs: Record<string, HarnessModelCatalog>;
}

/**
 * Refresh every ready harness's catalog and attach it to the detection report.
 *
 * Non-ready harnesses keep an explicit unavailable state rather than an empty
 * `ok` list, so the UI can show a retry instead of pretending there are zero
 * models.
 */
export async function attachModelCatalogs(
  harnesses: DetectedHarness[],
  instances: HarnessInstance[],
  options: { force?: boolean; only?: string; deps?: Partial<ModelProbeDeps> } = {},
): Promise<ModelCatalogScan> {
  recordVerifiedBinaries(harnesses);
  const catalogs: Record<string, HarnessModelCatalog> = {};
  const next = await Promise.all(
    harnesses.map(async (harness) => {
      if (options.only && options.only !== harness.id) {
        const existing = harness.models;
        if (existing) catalogs[harness.id] = existing;
        return harness;
      }
      if (harness.status !== "ready") {
        const catalog = emptyHarnessModelCatalog(
          harness.status === "missing"
            ? `${harness.name} is not installed on this runtime, so its models cannot be listed.`
            : `${harness.name} is installed but cannot be started (${harness.detail}), so its models cannot be listed.`,
        );
        catalogs[harness.id] = catalog;
        return { ...harness, models: catalog };
      }
      const catalog = await discoverCatalogForInstances(
        harness,
        configPathsFor(harness.id, instances),
        { force: options.force, deps: options.deps },
      );
      catalogs[harness.id] = catalog;
      return { ...harness, models: catalog };
    }),
  );
  return { harnesses: next, catalogs };
}

/** Test-only reset; the cache is process state, like detection's own cache. */
export function resetModelCatalogCache(): void {
  cache.clear();
}
