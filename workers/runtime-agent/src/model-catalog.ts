import {
  emptyHarnessModelCatalog,
  type DetectedHarness,
  type HarnessInstance,
  type HarnessModelCatalog,
} from "@autopilot/contracts";
import { readClaudeOAuth } from "./claude-credentials";
import { readCodexAuth } from "./codex-credentials";
import { workerHarness } from "./harness-modules";
import { PROBE_TIMEOUT_MS, runCommand, sanitizeDetail, type ModelProbeDeps } from "./harness-modules/model-kit";
import { recordVerifiedBinaries } from "./harnesses";
import { fetchJson } from "./util/http";
import { readJsonFile } from "./util/json";

// Probes and parsers live in their harness's module; re-exported for the existing tests.
export type { ModelProbeDeps } from "./harness-modules/model-kit";
export { parseProviderModels } from "./harness-modules/model-kit";
export { parseClaudeCachedModels } from "./harness-modules/claude";
export { parseOpencodeModels } from "./harness-modules/opencode";
export { parseGrokModels } from "./harness-modules/grok";
export { parseAntigravityModels } from "./harness-modules/antigravity";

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

const CACHE_TTL_MS = 5 * 60_000;
const DEFAULT_DEPS: ModelProbeDeps = {
  run: runCommand,
  fetchJson: (url, headers) => fetchJson(url, headers, { timeoutMs: PROBE_TIMEOUT_MS, sanitizeNetworkErrors: true }),
  readJson: readJsonFile,
  readClaudeOAuth,
  readCodexAuth,
};

async function probe(
  harness: DetectedHarness,
  configPath: string | null,
  deps: ModelProbeDeps,
): Promise<HarnessModelCatalog> {
  const models = workerHarness(harness.id)?.models;
  if (models) return models(harness, configPath, deps);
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
