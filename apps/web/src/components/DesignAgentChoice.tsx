import { useEffect, useState } from "react";
import type { DesignCapabilityView, DesignOutputMode } from "@autopilot/contracts";
import { fetchDesignCapabilities } from "../lib/api";
import { store, type UiState } from "../lib/store";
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

  useEffect(() => {
    if (!projectId) { setCapabilities(null); return; }
    let cancelled = false;
    void fetchDesignCapabilities(projectId).then(result => {
      if (cancelled) return;
      if (result.ok && result.capabilities) { setCapabilities(result.capabilities); setError(null); }
      else setError(result.error ?? "Could not read the project harnesses.");
    });
    return () => { cancelled = true; };
  }, [projectId]);

  const ready = (capabilities?.harnesses ?? []).filter(harness =>
    harness.status === "ready" && harness.allowed && (!mode || harness.modes.includes(mode)));
  return { ready, error, capabilities };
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
  const { ready, error } = useDesignHarnessChoices(projectId, mode);
  const selected = ready.some(harness => harness.adapter === state.designHarness) ? (state.designHarness ?? "") : "";
  const harnessLabel = compact ? "Design harness for next run" : "Design harness";
  const modelLabel = compact ? "Design model for next run" : "Design model";
  const selectModel = (next: string) => store.set({ designModel: next });
  const selectHarness = (next: string) => store.set(next === (state.designHarness ?? "")
    ? { designHarness: next }
    : { designHarness: next, designModel: "" });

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
      <label className="design-agent-choice-field">
        <span>Model</span>
        <input aria-label={modelLabel} value={state.designModel ?? ""}
          placeholder={selected ? `${selected} default` : "Project default"} maxLength={160}
          onChange={event => selectModel(event.target.value)} />
      </label>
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
    <label className="field"><span>Model</span>
      <input aria-label={modelLabel} value={state.designModel ?? ""}
        placeholder={selected ? `${selected} default` : "Project default"} maxLength={160}
        onChange={event => selectModel(event.target.value)} />
    </label>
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
