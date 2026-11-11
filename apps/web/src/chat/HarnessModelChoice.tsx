import type { HarnessModelCatalog } from "@autopilot/contracts";
import { ModelPicker, type ModelRefresh } from "../components/ModelPicker";

export interface HarnessOption {
  adapter: string;
  name: string;
}

/**
 * Harness and model for the next turn. Fully controlled: each surface decides
 * which harnesses it offers and how a choice is stored, so the same control
 * serves the composer and the design harness rail.
 */
export interface HarnessModelChoiceProps {
  harnesses: HarnessOption[];
  /** "" means the surface's default harness. */
  adapter: string;
  onAdapterChange: (next: string) => void;
  /** The harness whose models are listed; differs from `adapter` while the default is in use. */
  modelAdapter: string;
  catalog: HarnessModelCatalog;
  model: string;
  onModelChange: (next: string) => void;
  harnessLabel: string;
  modelLabel: string;
  defaultLabel?: string;
  allowNotSet?: boolean;
  notSetLabel?: string;
  disabled?: boolean;
  modelDisabled?: boolean;
  onRefresh?: ModelRefresh;
  error?: string | null;
  title?: string;
  variant?: "inline" | "field";
}

export function HarnessModelChoice({
  harnesses,
  adapter,
  onAdapterChange,
  modelAdapter,
  catalog,
  model,
  onModelChange,
  harnessLabel,
  modelLabel,
  defaultLabel = "Project default",
  allowNotSet = false,
  notSetLabel,
  disabled = false,
  modelDisabled = false,
  onRefresh,
  error,
  title,
  variant = "inline",
}: HarnessModelChoiceProps) {
  const inline = variant === "inline";
  const offline = adapter && !harnesses.some((harness) => harness.adapter === adapter);
  return (
    <div className={`harness-model-choice ${variant}`} title={title}>
      <label className={inline ? "harness-model-choice-field" : "field"}>
        <span>{inline ? "Harness" : "Agent harness"}</span>
        <select
          aria-label={harnessLabel}
          value={adapter}
          disabled={disabled}
          onChange={(event) => onAdapterChange(event.target.value)}
        >
          <option value="">{defaultLabel}</option>
          {harnesses.map((harness) => (
            <option key={harness.adapter} value={harness.adapter}>
              {harness.name}
            </option>
          ))}
          {offline ? <option value={adapter}>{adapter} (offline)</option> : null}
        </select>
      </label>
      <ModelPicker
        className={inline ? "harness-model-choice-field" : "field"}
        adapter={modelAdapter}
        catalog={catalog}
        value={model}
        label={modelLabel}
        onChange={onModelChange}
        allowNotSet={allowNotSet}
        notSetLabel={notSetLabel}
        disabled={disabled || modelDisabled || !modelAdapter}
        onRefresh={onRefresh}
        compact={inline}
      />
      {error ? (
        <span className="harness-model-choice-error" role="status">
          {error}
        </span>
      ) : null}
    </div>
  );
}
