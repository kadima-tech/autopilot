import { useState } from "react";
import { HARNESS_DEFAULT_MODEL, type HarnessModelCatalog } from "@autopilot/contracts";
import { relativeTime } from "../lib/api";
import {
  catalogFreshness,
  modelOptionLabel,
  modelSupport,
  selectedModelValue,
} from "../lib/models";

export interface ModelRefreshResult {
  ok: boolean;
  error?: string;
}

export type ModelRefresh = () => Promise<ModelRefreshResult | void> | ModelRefreshResult | void;

/**
 * The one model control used by every harness picker.
 *
 * It renders the live set, never a compiled list. "Harness default" is an
 * explicit option; an unset value is labelled as unset rather than presented
 * as a chosen model. A saved value that the current list no longer reports
 * stays selected and is explained with the valid alternatives, so a start can
 * be blocked instead of silently substituted.
 */
export function ModelPicker({
  adapter,
  catalog,
  value,
  onChange,
  label = "Model",
  id,
  disabled = false,
  allowNotSet = false,
  notSetLabel = "No model chosen",
  onRefresh,
  compact = false,
  showStatus = true,
  className,
}: {
  adapter: string;
  catalog: HarnessModelCatalog;
  value: string | null | undefined;
  onChange: (next: string) => void;
  label?: string;
  id?: string;
  disabled?: boolean;
  allowNotSet?: boolean;
  notSetLabel?: string;
  onRefresh?: ModelRefresh;
  compact?: boolean;
  showStatus?: boolean;
  className?: string;
}) {
  const [refreshing, setRefreshing] = useState(false);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const normalized = selectedModelValue(adapter, value);
  const support = modelSupport(adapter, value, catalog);
  const unsupported = support.state === "unsupported";
  const models = catalog.models;
  const refresh = async () => {
    if (!onRefresh || refreshing) return;
    setRefreshing(true);
    setRefreshError(null);
    try {
      const result = await onRefresh();
      if (result && !result.ok) setRefreshError(result.error ?? "The model list could not be refreshed.");
    } catch (err) {
      setRefreshError(err instanceof Error ? err.message : "The model list could not be refreshed.");
    } finally {
      setRefreshing(false);
    }
  };
  const showEmpty = allowNotSet || !normalized;
  const rootClass = ["model-picker", compact ? "compact" : "", className ?? ""].filter(Boolean).join(" ");

  return (
    <div className={rootClass} data-model-state={support.state} data-catalog-state={catalog.status}>
      <label className="model-picker-field">
        <span>{label}</span>
        <select
          id={id}
          aria-label={label}
          value={normalized}
          disabled={disabled}
          onChange={(event) => onChange(event.target.value)}
        >
          {showEmpty ? <option value="">{allowNotSet ? notSetLabel : "No model chosen"}</option> : null}
          {unsupported ? <option value={normalized}>{normalized} (unsupported)</option> : null}
          <option value={HARNESS_DEFAULT_MODEL}>
            Harness default — use the {adapter || "harness"} configured model
          </option>
          {models.map((model) => (
            <option key={model.id} value={model.id}>
              {modelOptionLabel(model)}
            </option>
          ))}
        </select>
      </label>
      {showStatus ? (
        <ModelCatalogStatus
          adapter={adapter}
          catalog={catalog}
          support={support}
          onRefresh={onRefresh ? refresh : undefined}
          refreshing={refreshing}
          refreshError={refreshError}
          compact={compact}
        />
      ) : null}
    </div>
  );
}

function ModelCatalogStatus({
  adapter,
  catalog,
  support,
  onRefresh,
  refreshing,
  refreshError,
  compact,
}: {
  adapter: string;
  catalog: HarnessModelCatalog;
  support: ReturnType<typeof modelSupport>;
  onRefresh?: () => void;
  refreshing: boolean;
  refreshError: string | null;
  compact: boolean;
}) {
  // With no harness chosen there is no catalog to report on; an error here is noise.
  if (!adapter) return null;
  const unavailable = catalog.status !== "ok" && catalog.models.length === 0;
  const stale = catalog.stale && catalog.models.length > 0;
  return (
    <div className={`model-catalog-status${compact ? " compact" : ""}`}>
      {support.state === "unsupported" && support.message ? (
        <p className="model-status error" role="alert">
          {support.message}
        </p>
      ) : null}
      {support.state === "unknown" && support.message ? (
        <p className="model-status warn" role="status">
          {support.message}
        </p>
      ) : null}
      {unavailable ? (
        <p className="model-status error" role="status">
          <strong>Model list unavailable.</strong>{" "}
          {catalog.detail ?? `${adapter || "This harness"} could not be queried.`}
        </p>
      ) : stale ? (
        <p className="model-status warn" role="status">
          Showing the last known list for {adapter}; it may be stale. {catalogFreshness(catalog, relativeTime)}.
          {catalog.detail ? ` ${catalog.detail}` : ""}
        </p>
      ) : catalog.status === "ok" ? (
        <span className="hint model-freshness">
          {catalogFreshness(catalog, relativeTime)} · {catalog.models.length} model
          {catalog.models.length === 1 ? "" : "s"}
        </span>
      ) : (
        <p className="model-status warn" role="status">
          {catalog.detail ?? `${adapter} did not return a usable model list.`}
        </p>
      )}
      {refreshError ? (
        <p className="model-status error" role="alert">
          {refreshError}
        </p>
      ) : null}
      {onRefresh ? (
        <button
          type="button"
          className="btn tiny"
          disabled={refreshing}
          onClick={onRefresh}
          title="Ask the runtime to re-read this harness's live model list"
        >
          {refreshing ? "Checking…" : unavailable || stale ? "Retry" : "Refresh"}
        </button>
      ) : null}
    </div>
  );
}

/**
 * A read-only catalog view for harness settings. It is the same freshness and
 * retry vocabulary as the picker, but lists every model instead of collapsing
 * the set into a dropdown.
 */
export function ModelCatalogPanel({
  adapter,
  catalog,
  onRefresh,
}: {
  adapter: string;
  catalog: HarnessModelCatalog;
  onRefresh?: ModelRefresh;
}) {
  const [refreshing, setRefreshing] = useState(false);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const unavailable = catalog.status !== "ok" && catalog.models.length === 0;
  const refresh = async () => {
    if (!onRefresh || refreshing) return;
    setRefreshing(true);
    setRefreshError(null);
    try {
      const result = await onRefresh();
      if (result && !result.ok) setRefreshError(result.error ?? "The model list could not be refreshed.");
    } catch (err) {
      setRefreshError(err instanceof Error ? err.message : "The model list could not be refreshed.");
    } finally {
      setRefreshing(false);
    }
  };
  return (
    <section className="harness-model-catalog" aria-label={`${adapter} model catalog`}>
      <div className="row">
        <strong>Live model catalog</strong>
        <span className="grow" />
        <span className="hint">{catalogFreshness(catalog, relativeTime)}</span>
        {onRefresh ? (
          <button
            type="button"
            className="btn tiny"
            disabled={refreshing}
            onClick={() => void refresh()}
            title="Ask the runtime to re-read this harness's live model list"
          >
            {refreshing ? "Checking…" : unavailable ? "Retry" : "Refresh"}
          </button>
        ) : null}
      </div>
      {unavailable ? (
        <p className="model-status error" role="status">
          <strong>Unavailable.</strong>{" "}
          {catalog.detail ?? `${adapter} could not be queried on the runtime.`}
        </p>
      ) : (
        <>
          {catalog.stale ? (
            <p className="model-status warn" role="status">
              Provider refresh failed; showing the last known list, which may be stale.
              {catalog.detail ? ` ${catalog.detail}` : ""}
            </p>
          ) : null}
          <ul className="harness-model-list">
            {catalog.models.map((model) => (
              <li key={model.id}>
                <span className="mono">{model.id}</span>
                {model.label !== model.id ? <span className="hint">{model.label}</span> : null}
                {model.default ? <span className="tag">default</span> : null}
              </li>
            ))}
          </ul>
        </>
      )}
      {refreshError ? (
        <p className="model-status error" role="alert">
          {refreshError}
        </p>
      ) : null}
    </section>
  );
}
