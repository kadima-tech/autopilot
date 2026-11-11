import { execFile } from "node:child_process";
import { readFile, stat } from "node:fs/promises";
import path from "node:path";
import {
  emptyHarnessModelCatalog,
  type DetectedHarness,
  type HarnessInstance,
  type HarnessModel,
  type HarnessModelCatalog,
} from "@autopilot/contracts";
import { claudeCredentialBlob } from "./claude-credentials";
import { harnessBinary } from "./harnesses";
import { recordVerifiedBinaries } from "./harnesses";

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

interface JsonResult {
  status: number;
  body: unknown;
  error: string | null;
}

export interface ModelProbeDeps {
  run: (binary: string, args: string[], env: NodeJS.ProcessEnv) => Promise<CommandResult>;
  fetchJson: (url: string, headers: Record<string, string>) => Promise<JsonResult>;
  readJson: (file: string) => Promise<unknown>;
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

async function fetchJson(url: string, headers: Record<string, string>): Promise<JsonResult> {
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
    return {
      status: response.status,
      body,
      error: response.ok ? null : `HTTP ${response.status}`,
    };
  } catch (err) {
    const aborted = err instanceof Error && err.name === "AbortError";
    return {
      status: 0,
      body: null,
      error: aborted ? `request timed out after ${PROBE_TIMEOUT_MS}ms` : "network request failed",
    };
  } finally {
    clearTimeout(timer);
  }
}

async function readJsonFile(file: string): Promise<unknown> {
  try {
    const info = await stat(file);
    if (!info.isFile() || info.size > 2 * 1024 * 1024) return null;
    return JSON.parse(await readFile(file, "utf8")) as unknown;
  } catch {
    return null;
  }
}

const DEFAULT_DEPS: ModelProbeDeps = {
  run: runCommand,
  fetchJson,
  readJson: readJsonFile,
};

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
  const rows = [root.data, root.models, root.items, root.results].find(Array.isArray);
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
    const id = modelId(entry.id ?? entry.model ?? entry.slug ?? entry.name);
    if (!id) continue;
    const label = modelId(entry.display_name ?? entry.displayName ?? entry.label ?? entry.name);
    const description = modelId(entry.description ?? entry.summary);
    models.push(fromId(id, label ?? id, description ? { description } : {}));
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
  if (harnessId === "claude") env.CLAUDE_CONFIG_DIR = configPath;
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

interface ClaudeCredentials {
  accessToken: string | null;
  apiKey: string | null;
}

async function claudeCredentials(configPath: string | null): Promise<ClaudeCredentials> {
  const apiKey = process.env.ANTHROPIC_API_KEY?.trim() || null;
  const dir = configPath || path.join(process.env.HOME ?? "", ".claude");
  let accessToken: string | null = null;
  const blob = await claudeCredentialBlob(dir);
  if (blob) {
    try {
      const root = JSON.parse(blob) as Record<string, unknown>;
      const oauth = root.claudeAiOauth as Record<string, unknown> | undefined;
      if (typeof oauth?.accessToken === "string" && oauth.accessToken.trim()) accessToken = oauth.accessToken.trim();
    } catch {
      accessToken = null;
    }
  }
  return { accessToken, apiKey };
}

interface CodexCredentials {
  accessToken: string | null;
  accountId: string | null;
  apiKey: string | null;
}

async function codexCredentials(configPath: string | null, deps: ModelProbeDeps): Promise<CodexCredentials> {
  const dir = configPath || path.join(process.env.HOME ?? "", ".codex");
  const raw = await deps.readJson(path.join(dir, "auth.json"));
  const root = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const tokens = root.tokens && typeof root.tokens === "object" ? (root.tokens as Record<string, unknown>) : {};
  return {
    accessToken: typeof tokens.access_token === "string" ? tokens.access_token : null,
    accountId: typeof tokens.account_id === "string" ? tokens.account_id : null,
    apiKey:
      (typeof root.OPENAI_API_KEY === "string" ? root.OPENAI_API_KEY : null) ??
      process.env.OPENAI_API_KEY?.trim() ??
      null,
  };
}

async function probeClaude(configPath: string | null, deps: ModelProbeDeps): Promise<HarnessModelCatalog> {
  const credentials = await claudeCredentials(configPath);
  const headers: Record<string, string> = {
    Accept: "application/json",
    "anthropic-version": "2023-06-01",
  };
  if (credentials.accessToken) {
    headers.Authorization = `Bearer ${credentials.accessToken}`;
    headers["anthropic-beta"] = "oauth-2025-04-20";
  } else if (credentials.apiKey) {
    headers["x-api-key"] = credentials.apiKey;
  } else {
    const dir = configPath || path.join(process.env.HOME ?? "", ".claude");
    const cached = parseClaudeCachedModels(await deps.readJson(path.join(dir, ".claude.json")));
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

  const response = await deps.fetchJson("https://api.anthropic.com/v1/models?limit=100", headers);
  const models = parseProviderModels(response.body);
  if (response.error || models.length === 0) {
    return {
      status: response.error ? "error" : "unavailable",
      models: [],
      stale: false,
      checkedAt: null,
      detail: response.error
        ? `Claude's model endpoint is unavailable (${response.error}). Retry, or sign in again if the session expired.`
        : "Claude returned no models for this sign-in.",
    };
  }
  return { status: "ok", models, stale: false, checkedAt: new Date().toISOString(), detail: null };
}

async function probeCodex(configPath: string | null, deps: ModelProbeDeps): Promise<HarnessModelCatalog> {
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
    const response = await deps.fetchJson("https://chatgpt.com/backend-api/codex/models", headers);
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

  return {
    status: "error",
    models: [],
    stale: false,
    checkedAt: null,
    detail: "Codex did not return a model list. Retry, or run `codex login` if the sign-in expired.",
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

  if (harness.id === "claude") return probeClaude(configPath, deps);
  if (harness.id === "codex") return probeCodex(configPath, deps);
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

/** Choose the account whose connection should answer for a harness. */
function configPathFor(harnessId: string, instances: HarnessInstance[]): string | null {
  const rows = instances.filter((instance) => instance.harnessId === harnessId);
  const ambient = rows.find((instance) => instance.configPath === null);
  return ambient?.configPath ?? rows[0]?.configPath ?? null;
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
      const catalog = await discoverModelCatalog(harness, configPathFor(harness.id, instances), {
        force: options.force,
        deps: options.deps,
      });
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
