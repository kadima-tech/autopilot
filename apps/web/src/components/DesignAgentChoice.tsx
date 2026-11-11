import { useEffect, useState } from "react";
import {
  emptyHarnessModelCatalog,
  HARNESS_DEFAULT_MODEL,
  type DesignCapabilityView,
  type DesignOutputMode,
} from "@autopilot/contracts";
import { fetchDesignCapabilities } from "../lib/api";
import { store, type UiState } from "../lib/store";
import { HarnessModelChoice, type HarnessModelChoiceProps } from "../chat/HarnessModelChoice";
import * as I from "./icons";

/**
 * Harnesses ready for the next design turn. Design shows the choice beside the
 * composer as well as in the harnesses rail so a failed stage can be retried on
 * another model without losing the review transcript or its artifacts.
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
 * The design surface's choice as `HarnessModelChoice` props. The selection
 * lives in the store, so the composer and the harnesses rail stay one choice.
 */
export function useDesignAgentChoice(state: UiState, projectId: string | null, mode: DesignOutputMode | null, compact: boolean) {
  const { ready, error, reload } = useDesignHarnessChoices(projectId, mode);
  const selected = ready.some(harness => harness.adapter === state.designHarness) ? (state.designHarness ?? "") : "";
  const capability = ready.find(harness => harness.adapter === selected) ?? null;
  const catalog = capability?.models ?? emptyHarnessModelCatalog(
    selected ? `${capability?.name ?? selected} has not reported a live model list yet.` : "Choose a harness to see its models.",
  );
  const choice: HarnessModelChoiceProps = {
    harnesses: ready.map(harness => ({ adapter: harness.adapter, name: harness.name })),
    adapter: selected,
    onAdapterChange: next => {
      if (next === (state.designHarness ?? "")) return;
      // A model belongs to the harness it was chosen for; carrying the old
      // provider's string over would be a silent, invalid choice.
      store.set({ designHarness: next, designModel: next ? HARNESS_DEFAULT_MODEL : "" });
    },
    modelAdapter: selected,
    catalog,
    model: state.designModel ?? "",
    onModelChange: next => store.set({ designModel: next }),
    harnessLabel: compact ? "Design harness for next run" : "Design harness",
    modelLabel: compact ? "Design model for next run" : "Design model",
    allowNotSet: !selected,
    notSetLabel: selected ? "Not set" : "Choose a harness first",
    onRefresh: async () => {
      const result = selected ? await store.refreshHarnessModels(selected) : { ok: true };
      reload();
      return result;
    },
    error,
    variant: compact ? "inline" : "field",
  };
  return { ready, choice };
}

/** The harnesses rail panel; the composer renders the same choice inline. */
export function DesignAgentChoice({ state, projectId, mode }: {
  state: UiState;
  projectId: string | null;
  mode: DesignOutputMode | null;
}) {
  const { ready, choice } = useDesignAgentChoice(state, projectId, mode, false);
  return <section className="design-run-settings" aria-label="Design harnesses">
    <div className="design-run-settings-head"><I.IconTerminal size={13} /><span>Next run</span></div>
    <HarnessModelChoice {...choice} />
    {ready.length > 0 ? <ul className="design-harness-list">
      {ready.map(harness => <li key={harness.adapter}>
        <span className="status-dot green" />
        <span className="grow">{harness.name}</span>
        <span className="faint">{harness.modes.length} mode{harness.modes.length === 1 ? "" : "s"}</span>
      </li>)}
    </ul> : <p className="hint">{projectId ? "No ready harness assigned to this project. Set one up in Project → Harnesses." : "Open a design ticket to see its harnesses."}</p>}
  </section>;
}
