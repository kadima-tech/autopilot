import {
  HARNESS_DEFAULT_MODEL,
  emptyHarnessModelCatalog,
  normalizeHarnessModel,
  type HarnessModel,
  type HarnessModelCatalog,
  type HarnessView,
  type RuntimeView,
} from "@autopilot/contracts";

/**
 * Live model selection in the browser.
 *
 * The daemon already merges every online runtime report into a harness row.
 * These helpers keep the selector honest when that row is missing (an old
 * runtime, or design capabilities fetched before the harness snapshot):
 * absence is an explicit unavailable state, never an empty success.
 */

export interface ModelCatalogSource {
  harnesses: HarnessView[];
  runtimes: RuntimeView[];
}

type Row = Record<string, unknown>;

function recordOf(value: unknown): Row | null {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Row) : null;
}

function clean(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const text = value.trim();
  return text ? text : null;
}

function safeModel(value: unknown): HarnessModel | null {
  if (typeof value === "string") {
    const id = clean(value);
    return id ? { id, label: id } : null;
  }
  const row = recordOf(value);
  if (!row) return null;
  const id = clean(row.id ?? row.model ?? row.slug ?? row.value ?? row.name);
  if (!id) return null;
  const label = clean(row.label ?? row.displayName ?? row.display_name ?? row.name) ?? id;
  const description = clean(row.description ?? row.summary);
  return {
    id,
    label,
    ...(description ? { description } : {}),
    ...(row.default === true ? { default: true } : {}),
  };
}

/** Coerce a runtime report into the same shape the daemon returns. */
export function safeCatalog(value: unknown, detail?: string): HarnessModelCatalog {
  const row = recordOf(value);
  if (!row) return emptyHarnessModelCatalog(detail ?? "No live model list has been reported for this harness.");
  const status =
    row.status === "ok" || row.status === "error" || row.status === "unavailable"
      ? row.status
      : "unavailable";
  const models: HarnessModel[] = [];
  const seen = new Set<string>();
  for (const raw of Array.isArray(row.models) ? row.models : []) {
    const model = safeModel(raw);
    if (!model || seen.has(model.id)) continue;
    seen.add(model.id);
    models.push(model);
  }
  const checkedAt = clean(row.checkedAt);
  const reportedDetail = clean(row.detail);
  if (status === "ok" && models.length === 0) {
    return {
      status: "unavailable",
      models: [],
      stale: row.stale === true,
      checkedAt,
      detail: reportedDetail ?? detail ?? "The harness returned no supported models.",
    };
  }
  return {
    status,
    models,
    stale: row.stale === true,
    checkedAt,
    detail: reportedDetail ?? detail ?? null,
  };
}

function catalogRank(catalog: HarnessModelCatalog): number {
  if (catalog.status === "ok") return 3;
  if (catalog.models.length > 0) return 2;
  if (catalog.status === "error") return 1;
  return 0;
}

function legacyCatalog(adapter: string, models: unknown): HarnessModelCatalog | null {
  if (!Array.isArray(models)) return null;
  const rows: HarnessModel[] = [];
  for (const raw of models) {
    if (typeof raw !== "string") continue;
    const prefix = `${adapter}/`;
    if (!raw.startsWith(prefix)) continue;
    const id = raw.slice(prefix.length).trim();
    if (!id || id === HARNESS_DEFAULT_MODEL) continue;
    rows.push({ id, label: id });
  }
  return rows.length > 0
    ? {
        status: "ok",
        models: rows,
        stale: false,
        checkedAt: null,
        detail: "Reported by the runtime's legacy model capability.",
      }
    : null;
}

/** The freshest catalog this browser has for one adapter. */
export function catalogForAdapter(
  source: ModelCatalogSource,
  adapter: string | null | undefined,
): HarnessModelCatalog {
  const id = (adapter ?? "").trim();
  if (!id) return emptyHarnessModelCatalog("Choose a harness to see its models.");

  const harness = source.harnesses.find((row) => row.adapter === id || row.id === id);
  const harnessCatalog = harness?.models;
  const fromRuntimes: HarnessModelCatalog[] = [];
  for (const runtime of source.runtimes) {
    const caps = recordOf(runtime.capabilities) ?? {};
    for (const raw of Array.isArray(caps.harnesses) ? caps.harnesses : []) {
      const row = recordOf(raw);
      if (!row || clean(row.adapter ?? row.id) !== id) continue;
      fromRuntimes.push(safeCatalog(row.models));
    }
    // A runtime old enough to predate per-harness catalogs still reports the
    // flat model list. It is a real source, not a fabricated one.
    if (fromRuntimes.length === 0) {
      const legacy = legacyCatalog(id, caps.models);
      if (legacy) fromRuntimes.push(legacy);
    }
  }
  const runtimeCatalog =
    fromRuntimes.length > 0
      ? fromRuntimes.reduce((best, next) => (catalogRank(next) > catalogRank(best) ? next : best))
      : null;

  // Prefer a merged daemon catalog with real models. An empty unavailable row
  // must not hide a legacy runtime report that does have models.
  if (harnessCatalog && (harnessCatalog.models.length > 0 || !runtimeCatalog)) return harnessCatalog;
  return runtimeCatalog ?? harnessCatalog ?? emptyHarnessModelCatalog(`No live model list has been reported for "${id}".`);
}

/** The select value for a stored model, native to the harness. */
export function selectedModelValue(adapter: string, value: string | null | undefined): string {
  return normalizeHarnessModel(value, adapter) ?? "";
}

export function modelOptionLabel(model: HarnessModel): string {
  const base = model.label && model.label !== model.id ? `${model.label} (${model.id})` : model.id;
  return model.default ? `${base} — reported default` : base;
}

export type ModelSupportState = "unset" | "default" | "supported" | "unsupported" | "unknown";

export interface ModelSupport {
  state: ModelSupportState;
  /** The native value, or null when nothing is selected. */
  value: string | null;
  /** Readable explanation for an unsupported/unverified choice. */
  message: string | null;
  /** The live values a user can pick instead. */
  alternatives: string[];
}

function alternativesText(catalog: HarnessModelCatalog): string {
  if (catalog.models.length === 0) return "none are currently reported";
  return catalog.models.map((model) => model.id).join(", ");
}

/**
 * Whether a saved choice is still supported.
 *
 * An unavailable catalog is "unknown", not "unsupported": a provider outage
 * must not invalidate a saved choice or make the UI claim a model was removed.
 * Only a live (or last-known, explicitly stale) list can reject a value.
 */
export function modelSupport(
  adapter: string,
  value: string | null | undefined,
  catalog: HarnessModelCatalog,
): ModelSupport {
  if (!adapter.trim()) return { state: "unset", value: null, message: null, alternatives: [] };
  const normalized = normalizeHarnessModel(value, adapter);
  if (!normalized) return { state: "unset", value: null, message: null, alternatives: [] };
  if (normalized === HARNESS_DEFAULT_MODEL) {
    return { state: "default", value: normalized, message: null, alternatives: [] };
  }

  const checked = catalog.status === "ok" || catalog.models.length > 0;
  if (!checked) {
    return {
      state: "unknown",
      value: normalized,
      message: `The live model list for ${adapter} could not be checked, so "${normalized}" could not be verified. Retry the list before starting.`,
      alternatives: catalog.models.map((model) => model.id),
    };
  }

  const supported = catalog.models.find(
    (model) => model.id === normalized || model.label.toLowerCase() === normalized.toLowerCase(),
  );
  if (supported) {
    return { state: "supported", value: normalized, message: null, alternatives: [] };
  }
  const stale = catalog.stale ? " The list may be stale." : "";
  return {
    state: "unsupported",
    value: normalized,
    message: `"${normalized}" is not currently reported by ${adapter}.${stale} Choose one of: ${alternativesText(catalog)}`,
    alternatives: catalog.models.map((model) => model.id),
  };
}

/** A compact freshness line for a catalog panel. */
export function catalogFreshness(catalog: HarnessModelCatalog, checkedLabel: (iso: string) => string): string {
  if (catalog.status !== "ok" && catalog.models.length === 0) return "Not checked";
  if (!catalog.checkedAt) return catalog.stale ? "Last known list, check time unknown" : "Check time unknown";
  const when = checkedLabel(catalog.checkedAt);
  return catalog.stale ? `Last checked ${when} · may be stale` : `Last checked ${when}`;
}
