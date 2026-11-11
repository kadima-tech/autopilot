import {
  HARNESS_DEFAULT_MODEL,
  emptyHarnessModelCatalog,
  normalizeHarnessModel,
  type HarnessModel,
  type HarnessModelCatalog,
  type HarnessModelStatus,
} from "@autopilot/contracts";

/**
 * Model catalogs at the control-plane boundary.
 *
 * Runtime capabilities are JSON written by another process, so every field is
 * coerced rather than trusted. Validation is intentionally explicit: a model
 * the runtime currently reports is accepted; a removed model is rejected with
 * the valid alternatives; an unavailable catalog is treated as unknown, not as
 * an empty set that could falsely invalidate every saved choice.
 */

type Row = Record<string, any>;

const STATUSES: HarnessModelStatus[] = ["ok", "unavailable", "error"];

function recordOf(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function clean(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const text = value.trim();
  return text ? text.slice(0, 240) : null;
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

/** Coerce one runtime-reported catalog; `null` becomes an explicit unavailable state. */
export function safeModelCatalog(value: unknown, detail?: string): HarnessModelCatalog {
  const row = recordOf(value);
  if (!row) {
    return emptyHarnessModelCatalog(detail ?? "No live model list has been reported for this harness.");
  }
  const status = STATUSES.includes(row.status as HarnessModelStatus)
    ? (row.status as HarnessModelStatus)
    : "unavailable";
  const models: HarnessModel[] = [];
  const seen = new Set<string>();
  if (Array.isArray(row.models)) {
    for (const raw of row.models) {
      const model = safeModel(raw);
      if (!model || seen.has(model.id)) continue;
      seen.add(model.id);
      models.push(model);
    }
  }
  const checkedAt = typeof row.checkedAt === "string" && row.checkedAt ? row.checkedAt : null;
  const reportedDetail = typeof row.detail === "string" && row.detail.trim() ? row.detail.trim() : null;
  // A successful probe with no models is not a usable catalog. Surface it as
  // unavailable so the UI offers a retry instead of an empty dropdown.
  if (status === "ok" && models.length === 0) {
    return {
      status: "unavailable",
      models: [],
      stale: row.stale === true,
      checkedAt,
      detail: detail ?? "The harness returned no supported models.",
    };
  }
  return {
    status,
    models,
    stale: row.stale === true,
    checkedAt,
    detail: reportedDetail ?? (detail ?? null),
  };
}

/** Runtime rows as reported by `/api/runtimes` or a direct capabilities query. */
export interface RuntimeCapabilitiesRow {
  capabilities?: unknown;
}

function legacyCatalog(adapter: string, models: unknown): HarnessModelCatalog | null {
  if (!Array.isArray(models)) return null;
  const rows: HarnessModel[] = [];
  for (const raw of models) {
    if (typeof raw !== "string") continue;
    const value = raw.trim();
    if (!value) continue;
    const prefix = `${adapter}/`;
    if (value.startsWith(prefix)) {
      const id = value.slice(prefix.length);
      if (id && id !== HARNESS_DEFAULT_MODEL) rows.push({ id, label: id });
    }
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

/**
 * Build one catalog per adapter from every online runtime report.
 *
 * A healthy catalog wins over a failed one; otherwise the first report wins so
 * a stale list is not replaced by an empty one from another machine.
 */
export function catalogsFromRuntimes(runtimes: RuntimeCapabilitiesRow[]): Map<string, HarnessModelCatalog> {
  const byAdapter = new Map<string, HarnessModelCatalog>();
  const rank = (catalog: HarnessModelCatalog) =>
    catalog.status === "ok" ? 3 : catalog.models.length > 0 ? 2 : catalog.status === "error" ? 1 : 0;

  for (const runtime of runtimes) {
    const caps = recordOf(runtime.capabilities) ?? {};
    const legacyModels = caps.models;
    for (const raw of Array.isArray(caps.harnesses) ? caps.harnesses : []) {
      const harness = recordOf(raw);
      if (!harness) continue;
      const adapter = clean(harness.adapter) ?? clean(harness.id);
      if (!adapter || adapter === "scripted") continue;
      const catalog = safeModelCatalog(harness.models);
      const current = byAdapter.get(adapter);
      if (!current || rank(catalog) > rank(current)) byAdapter.set(adapter, catalog);
    }
    for (const raw of Array.isArray(caps.adapters) ? caps.adapters : []) {
      const adapter = clean(raw);
      if (!adapter || adapter === "scripted") continue;
      if (byAdapter.has(adapter)) continue;
      const catalog = legacyCatalog(adapter, legacyModels);
      if (catalog) byAdapter.set(adapter, catalog);
    }
  }
  return byAdapter;
}

/**
 * Keep the last known good list when a fresh probe fails.
 *
 * The runtime already does this inside one process. The control plane repeats
 * it at the persistence boundary so a runtime restart cannot replace a usable
 * list with an empty error; the result is explicitly stale so the UI can say
 * the provider could not be re-read.
 */
export function mergeModelCatalogWithLastKnown(
  previous: HarnessModelCatalog | null | undefined,
  next: HarnessModelCatalog,
): HarnessModelCatalog {
  if (!previous || previous.models.length === 0) return next;
  if (next.status === "ok" || next.models.length > 0) return next;
  const detail = next.detail ?? "The model list could not be refreshed.";
  return {
    ...previous,
    status: next.status,
    stale: true,
    detail: /may be stale/i.test(detail)
      ? detail
      : `${detail} Showing the last known list, which may be stale.`,
  };
}

/** The catalog for one adapter; missing is an explicit unavailable state. */
export function catalogForAdapter(
  catalogs: Map<string, HarnessModelCatalog>,
  adapter: string,
): HarnessModelCatalog {
  return (
    catalogs.get(adapter) ??
    emptyHarnessModelCatalog(`No live model list has been reported for "${adapter}".`)
  );
}

export interface ModelChoice {
  /** Value persisted on the run/lease; an explicit default is `<adapter>/default`. */
  model: string;
  /** Human-readable choice for UI/audit. */
  label: string;
  /** True when the choice is the explicitly selected harness default. */
  harnessDefault: boolean;
  /** True when the catalog could not be checked, so support is unknown. */
  unverified: boolean;
}

export type ModelValidation =
  | { ok: true; choice: ModelChoice }
  | { ok: false; error: string };

function alternatives(catalog: HarnessModelCatalog): string {
  return catalog.models.map((model) => model.id).join(", ");
}

/**
 * Validate a model against a harness catalog.
 *
 * - no value: the caller decides whether a default is appropriate;
 * - explicit default: always accepted, and stored as `<adapter>/default`;
 * - known list: exact id (or unique label) required, otherwise readable error;
 * - unavailable list: accepted as unverified, because absence of evidence is
 *   not evidence the model was removed.
 */
export function validateModelChoice(
  adapter: string,
  requested: string | null | undefined,
  catalog: HarnessModelCatalog,
): ModelValidation | { ok: true; choice: null } {
  const normalized = normalizeHarnessModel(requested, adapter);
  if (!normalized) return { ok: true, choice: null };

  if (normalized === HARNESS_DEFAULT_MODEL) {
    return {
      ok: true,
      choice: {
        model: `${adapter}/${HARNESS_DEFAULT_MODEL}`,
        label: "Harness default",
        harnessDefault: true,
        unverified: false,
      },
    };
  }

  if (catalog.status === "ok" || catalog.models.length > 0) {
    const exact = catalog.models.find((model) => model.id === normalized);
    const byLabel = exact
      ? null
      : catalog.models.filter((model) => model.label.toLowerCase() === normalized.toLowerCase());
    const match = exact ?? (byLabel?.length === 1 ? byLabel[0] : null);
    if (!match) {
      const stale = catalog.stale ? " (the list may be stale)" : "";
      return {
        ok: false,
        error: `"${normalized}" is not a model ${adapter} currently reports${stale}. Choose one of: ${alternatives(catalog)}`,
      };
    }
    return {
      ok: true,
      choice: {
        model: match.id.startsWith(`${adapter}/`) ? match.id : `${adapter}/${match.id}`,
        label: match.label,
        harnessDefault: false,
        unverified: false,
      },
    };
  }

  return {
    ok: true,
    choice: {
      model: normalized.startsWith(`${adapter}/`) ? normalized : `${adapter}/${normalized}`,
      label: normalized,
      harnessDefault: false,
      unverified: true,
    },
  };
}

/**
 * The model to use when the caller did not choose one.
 *
 * This is only called after a harness is routed. It prefers the harness's own
 * reported default, then the first live model, then the explicit harness-default
 * sentinel. It never invents a model name from a compiled list.
 */
export function defaultModelFor(adapter: string, catalog: HarnessModelCatalog): string {
  if (adapter === "scripted") return "scripted/deterministic";
  if (catalog.status === "ok" && catalog.models.length > 0) {
    const chosen = (catalog.models.find((model) => model.default) ?? catalog.models[0]).id;
    // Harnesses may report bare ids ("sonnet"); every stored model is qualified,
    // otherwise a later validation reads it as belonging to another provider.
    return chosen.startsWith(`${adapter}/`) ? chosen : `${adapter}/${chosen}`;
  }
  return `${adapter}/${HARNESS_DEFAULT_MODEL}`;
}

/** A readable list for errors and UI hints. */
export function modelAlternativesText(catalog: HarnessModelCatalog): string {
  if (catalog.models.length === 0) return "no alternatives are currently reported";
  return alternatives(catalog);
}

/** Extract adapter/model from a row's capabilities without losing the raw report. */
export function modelCatalogRows(runtimes: Row[]): RuntimeCapabilitiesRow[] {
  return runtimes.map((runtime) => ({
    capabilities:
      typeof runtime.capabilities === "string" ? JSON.parse(runtime.capabilities) : runtime.capabilities,
  }));
}
