import type { DesignModeOffering, DesignOutputMode } from "@autopilot/contracts";
import * as I from "./icons";

/**
 * Pure offering grid so the unavailable states are testable without a live API.
 *
 * The review dialog that used to own this grid was the project-level entry.
 * Design is now created by the Needs design flag on a feature ticket, so only
 * the capability grid remains as a reusable presentational piece.
 */
export function DesignModeOfferingGrid({
  modes,
  selected,
  onSelect,
}: {
  modes: DesignModeOffering[];
  selected: DesignOutputMode;
  onSelect: (mode: DesignOutputMode) => void;
}) {
  return (
    <div className="design-offer-grid">
      {modes.map((entry) => (
        <button
          key={entry.id}
          type="button"
          className="design-offer-card"
          data-selected={selected === entry.id}
          data-available={entry.available}
          disabled={!entry.available}
          aria-pressed={selected === entry.id}
          onClick={() => entry.available && onSelect(entry.id)}
        >
          <span className="design-offer-title">
            {entry.available ? <I.IconCheck size={12} /> : <I.IconShield size={12} />}
            {entry.label}
            {!entry.available ? <span className="tag muted">unavailable</span> : null}
          </span>
          <span className="design-offer-description">{entry.description}</span>
          <span className={entry.available ? "design-offer-reason" : "design-offer-reason unavailable"}>
            {entry.reason}
          </span>
          {entry.available && entry.qualifiedHarnesses.length > 0 ? (
            <span className="design-offer-harnesses">
              {entry.qualifiedHarnesses.map((harness) => harness.name).join(" · ")}
            </span>
          ) : null}
        </button>
      ))}
    </div>
  );
}
