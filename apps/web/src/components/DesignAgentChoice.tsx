import { useEffect, useState } from "react";
import {
  emptyHarnessModelCatalog,
  HARNESS_DEFAULT_MODEL,
  type DesignCapabilityView,
  type DesignOutputMode,
} from "@autopilot/contracts";
import { fetchDesignCapabilities } from "../lib/api";
import { store, type UiState } from "../lib/store";
import { ModelPicker } from "./ModelPicker";
import * as I from "./icons";

/**
 * Harness and model choice for the next design turn.
 *
 * Design has no terminal, but it does have the same runtime capacity as
 * engineering. The picker appears beside the composer as well as in the
 * harnesses rail so a failed stage can be retried on another model without
 * losing the review transcript or its artifacts.
 */
export function useDesignHarnessChoices(projectId: string | null, mode: DesignOutputMode | null) {
  const [capabilities, setCapabilities] = useState<DesignCapabilityView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [version, setVersion] = useState(0);

  useEffect(() => {
    if (!projectId) { setCapabilities(null); return; }
    let cancelled = false;
    void fetchDesignCapabilities(projectId).then(result => {
      if (cancelled) return;
      if (result.ok && result.capabilities) { setCapabilities(result.capabilities); setError(null); }
      else setError(result.error ?? "Could not read the project harnesses.");
    });
    return () => { cancelled = true; };
  }, [projectId, version]);

  const ready = (capabilities?.harnesses ?? []).filter(harness =>
    harness.status === "ready" && harness.allowed && (!mode || harness.modes.includes(mode)));
  return { ready, error, capabilities, reload: () => setVersion(current => current + 1) };
}

/**
 * The same choice in two sizes: a full panel for the harnesses rail and an
 * inline control for the composer, where a model failure is discovered.
 */
export function DesignAgentChoice({ state, projectId, mode, compact = false }: {
  state: UiState;
  projectId: string | null;
  mode: DesignOutputMode | null;
  compact?: boolean;
}) {
  const { ready, error, reload } = useDesignHarnessChoices(projectId, mode);
  const selected = ready.some(harness => harness.adapter === state.designHarness) ? (state.designHarness ?? "") : "";
  const capability = ready.find(harness => harness.adapter === selected) ?? null;
  const catalog = capability?.models ?? emptyHarnessModelCatalog(
    selected ? `${capability?.name ?? selected} has not reported a live model list yet.` : "Choose a harness to see its models.",
  );
  const harnessLabel = compact ? "Design harness for next run" : "Design harness";
  const modelLabel = compact ? "Design model for next run" : "Design model";
  const selectModel = (next: string) => store.set({ designModel: next });
  const selectHarness = (next: string) => {
    if (next === (state.designHarness ?? "")) return;
    // A model belongs to the harness it was chosen for. Selecting a new
    // harness starts on the explicit harness-default option; retaining the old
    // provider's string would be a silent, invalid carry-over.
    store.set({ designHarness: next, designModel: next ? HARNESS_DEFAULT_MODEL : "" });
  };
  const refreshModels = async () => {
    const result = selected ? await store.refreshHarnessModels(selected) : { ok: true };
    reload();
    return result;
  };
  const modelField = (
    <ModelPicker
      className={compact ? "design-agent-choice-field" : "field"}
      adapter={selected}
      catalog={catalog}
      value={state.designModel ?? ""}
      label={modelLabel}
      disabled={!selected}
      allowNotSet={!selected}
      notSetLabel={selected ? "Not set" : "Choose a harness first"}
      onChange={selectModel}
      onRefresh={refreshModels}
      compact={compact}
    />
  );

  if (compact) {
    return <div className="design-agent-choice" aria-label="Design run model">
      <label className="design-agent-choice-field">
        <span>Harness</span>
        <select aria-label={harnessLabel} value={selected} onChange={event => selectHarness(event.target.value)}>
          <option value="">Project default</option>
          {ready.map(harness => <option key={harness.adapter} value={harness.adapter}>{harness.name}</option>)}
          {selected && !ready.some(harness => harness.adapter === selected)
            ? <option value={selected}>{selected} (offline)</option>
            : null}
        </select>
      </label>
      {modelField}
      {error ? <span className="design-run-error" role="status">{error}</span> : null}
    </div>;
  }

  return <section className="design-run-settings" aria-label="Design harnesses">
    <div className="design-run-settings-head"><I.IconTerminal size={13} /><span>Next run</span></div>
    <label className="field"><span>Agent harness</span>
      <select aria-label={harnessLabel} value={selected} onChange={event => selectHarness(event.target.value)}>
        <option value="">Project default</option>
        {ready.map(harness => <option key={harness.adapter} value={harness.adapter}>{harness.name}</option>)}
      </select>
    </label>
    {modelField}
    {ready.length > 0 ? <ul className="design-harness-list">
      {ready.map(harness => <li key={harness.adapter}>
        <span className="status-dot green" />
        <span className="grow">{harness.name}</span>
        <span className="faint">{harness.modes.length} mode{harness.modes.length === 1 ? "" : "s"}</span>
      </li>)}
    </ul> : <p className="hint">{projectId ? "No ready harness assigned to this project. Set one up in Project → Harnesses." : "Open a design ticket to see its harnesses."}</p>}
    {error ? <p className="design-run-error">{error}</p> : null}
  </section>;
}
