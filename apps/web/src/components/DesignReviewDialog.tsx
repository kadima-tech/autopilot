import { useEffect, useState } from "react";
import type { DesignCapabilityView, DesignOutputMode, DesignReviewView } from "@autopilot/contracts";
import { fetchDesignCapabilities, postCommand } from "../lib/api";
import type { DesignModeOffering } from "@autopilot/contracts";
import * as I from "./icons";

/** Pure offering grid so the unavailable states are testable without a live API. */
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

export function DesignReviewDialog({
  projectId,
  projectTaskId,
  defaultTitle = "",
  defaultBrief = "",
  onClose,
  onStarted,
}: {
  projectId: string;
  projectTaskId?: string | null;
  defaultTitle?: string;
  defaultBrief?: string;
  onClose: () => void;
  onStarted: (review: DesignReviewView) => void;
}) {
  const [title, setTitle] = useState(defaultTitle);
  const [brief, setBrief] = useState(defaultBrief);
  const [mode, setMode] = useState<DesignOutputMode>("annotated-spec");
  const [packId, setPackId] = useState("");
  const [capabilities, setCapabilities] = useState<DesignCapabilityView | null>(null);
  const [capabilityError, setCapabilityError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    void fetchDesignCapabilities(projectId).then((result) => {
      if (!live) return;
      if (result.ok && result.capabilities) {
        setCapabilities(result.capabilities);
        const firstAvailable = result.capabilities.modes.find((entry) => entry.available);
        if (firstAvailable) setMode(firstAvailable.id);
      } else {
        setCapabilityError(result.error ?? "Could not read harness capabilities.");
      }
    });
    return () => {
      live = false;
    };
  }, [projectId]);

  const selectedMode = capabilities?.modes.find((entry) => entry.id === mode) ?? null;
  const selectedPack = packId ? capabilities?.packs.find((entry) => entry.id === packId) ?? null : null;
  const selectedPackCannotRunMode =
    selectedPack && !selectedPack.modes.includes(mode)
      ? `${selectedPack.name} cannot produce ${selectedMode?.label ?? mode}.`
      : null;
  const canStart =
    Boolean(title.trim()) &&
    Boolean(brief.trim()) &&
    Boolean(selectedMode?.available) &&
    !selectedPackCannotRunMode &&
    !busy;

  const submit = async () => {
    if (!canStart) return;
    setBusy(true);
    setError(null);
    const result = await postCommand("design.review.start", {
      projectId,
      ...(projectTaskId ? { projectTaskId } : {}),
      title: title.trim(),
      brief: brief.trim(),
      mode,
      ...(packId ? { packId } : {}),
    });
    setBusy(false);
    if (!result.ok) {
      setError(result.error ?? "Could not start the design review.");
      return;
    }
    const review = result.result?.review as DesignReviewView | undefined;
    if (!review) {
      setError("The review was created but could not be read back.");
      return;
    }
    onStarted(review);
  };

  return (
    <div className="overlay" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <div className="modal design-review-modal" role="dialog" aria-label="Start design review">
        <div className="modal-head">
          <span>Start design review</span>
          <button className="icon-btn" onClick={onClose} aria-label="Close">
            ×
          </button>
        </div>
        <div className="modal-body design-review-dialog-body">
          <div className="field">
            <label htmlFor="design-review-title">Review title</label>
            <input
              id="design-review-title"
              autoFocus
              value={title}
              maxLength={300}
              placeholder="Review the onboarding surface"
              onChange={(event) => setTitle(event.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="design-review-brief">Design brief</label>
            <textarea
              id="design-review-brief"
              rows={8}
              value={brief}
              maxLength={60000}
              placeholder={"## Problem\nWhat is wrong today?\n\n## Success criteria\nHow will a reviewer know it worked?"}
              onChange={(event) => setBrief(event.target.value)}
            />
            <span className="hint">G1 will approve this brief. Approved versions are immutable.</span>
          </div>

          <div className="design-mode-picker" role="group" aria-label="Output mode">
            <span className="field-label-row">
              <span>Output mode</span>
              {capabilities ? <span className="hint">Probed from ready, project-assigned harnesses.</span> : null}
            </span>
            {capabilityError ? <div className="banner">{capabilityError}</div> : null}
            {!capabilities && !capabilityError ? <div className="empty-note">Probing harness capability…</div> : null}
            <DesignModeOfferingGrid
              modes={capabilities?.modes ?? []}
              selected={mode}
              onSelect={setMode}
            />
          </div>

          <div className="field">
            <label htmlFor="design-review-pack">Skill pack</label>
            <select
              id="design-review-pack"
              value={packId}
              onChange={(event) => setPackId(event.target.value)}
            >
              <option value="">Built-in stage prompts (no pack)</option>
              {(capabilities?.packs ?? []).map((pack) => (
                <option key={pack.id} value={pack.id} disabled={!pack.available}>
                  {pack.name}
                  {pack.available ? "" : " — unavailable"}
                </option>
              ))}
            </select>
            {selectedPack ? (
              <div className="design-pack-note" data-available={selectedPack.available}>
                <span>{selectedPack.summary}</span>
                <span className="hint">
                  Covers {selectedPack.stages.join(", ")}. Other stages use built-in prompts.
                </span>
                {!selectedPack.available ? <span className="error-text">{selectedPack.reason}</span> : null}
                {selectedPack.available ? <span className="hint">{selectedPack.reason}</span> : null}
              </div>
            ) : (
              <span className="hint">
                Built-in prompts cover all five stages. Packs only replace the stages they declare.
              </span>
            )}
          </div>

          {selectedPackCannotRunMode ? <div className="banner">{selectedPackCannotRunMode}</div> : null}
          {selectedMode && !selectedMode.available ? <div className="banner">{selectedMode.reason}</div> : null}
          {error ? <div className="banner">{error}</div> : null}
        </div>
        <div className="modal-foot">
          <span className="hint">
            Single decision maker · three gates · no worker starts from this review.
          </span>
          <span className="grow" />
          <button className="btn" onClick={onClose}>
            Cancel
          </button>
          <button className="btn primary" disabled={!canStart} onClick={() => void submit()}>
            {busy ? "Creating…" : "Create review"}
          </button>
        </div>
      </div>
    </div>
  );
}
