import { useEffect, useMemo, useState } from "react";
import {
  DESIGN_GATES,
  DESIGN_STAGES,
  DESIGN_STAGE_LABELS,
  type DesignArtifact,
  type DesignCapabilityView,
  type DesignGate,
  type DesignReviewView,
  type DesignStage,
  type DesignVersionView,
} from "@autopilot/contracts";
import { fetchDesignCapabilities, fetchDesignReview, postCommand, relativeTime } from "../lib/api";
import { store } from "../lib/store";
import { Markdown } from "./Markdown";
import * as I from "./icons";

const STATUS_LABEL: Record<DesignReviewView["status"], string> = {
  in_progress: "In progress",
  approved: "Spec approved",
  handed_off: "Handed off",
  blocked: "Blocked",
};

function approvedGate(review: DesignReviewView, gate: DesignGate) {
  return (
    review.gates
      .filter((decision) => decision.gate === gate && decision.decision === "approved")
      .sort((a, b) => b.createdAt.localeCompare(a.createdAt))[0] ?? null
  );
}

function latestVersion(review: DesignReviewView, stage: DesignStage): DesignVersionView | null {
  return review.stageVersions[stage]?.at(-1) ?? null;
}

function canRunStage(review: DesignReviewView, stage: DesignStage): boolean {
  if (review.status === "handed_off") return false;
  const g1 = approvedGate(review, "g1");
  const g2 = approvedGate(review, "g2");
  const g3 = approvedGate(review, "g3");
  if (stage === "brief") return !g1;
  if (stage === "critique") return Boolean(g1) && !g2;
  if (stage === "directions") return Boolean(g1) && Boolean(latestVersion(review, "critique")) && !g2;
  if (stage === "spec") return Boolean(g2);
  if (stage === "handoff") return Boolean(g3) && !review.handoffVersionId;
  return false;
}

function stageTone(review: DesignReviewView, stage: DesignStage): "locked" | "current" | "approved" | "draft" {
  const gate = DESIGN_GATES.find((entry) => entry.stage === stage);
  if (gate && approvedGate(review, gate.id)) return "approved";
  if (review.pinnedSpecVersionId && stage === "spec") return "approved";
  if (review.status === "handed_off" && stage === "handoff") return "approved";
  if (review.pinnedSpecVersionId && stage === "handoff") return "current";
  if (review.nextStage === stage && !review.awaitingGate) return "current";
  if (latestVersion(review, stage)) return review.awaitingGate && gate?.id === review.awaitingGate ? "current" : "draft";
  if (!canRunStage(review, stage)) return "locked";
  return "current";
}

function ArtifactView({ artifact, harness }: { artifact: DesignArtifact; harness: string }) {
  return (
    <div className="design-artifact">
      {artifact.format === "markdown" ? (
        <div className="design-artifact-markdown">
          <Markdown text={artifact.body} />
        </div>
      ) : artifact.format === "html" ? (
        <iframe
          className="design-html-preview"
          title={`${artifact.title} — interactive HTML prototype`}
          sandbox="allow-scripts"
          srcDoc={artifact.body}
        />
      ) : (
        <div className="design-artifact-image">
          <p>Generated image</p>
          <p className="hint">
            {artifact.image?.available
              ? artifact.image.alt
              : "No image artifact was produced. This mode requires a harness that can generate images."}
          </p>
        </div>
      )}

      {artifact.directions?.length ? (
        <div className="design-direction-list">
          {artifact.directions.map((direction) => (
            <article className="design-direction-card" key={direction.id}>
              <div className="design-direction-head">
                <strong>{direction.name}</strong>
                <span className="mono faint">{direction.id}</span>
              </div>
              <p>{direction.summary}</p>
              <ul>
                {direction.tradeoffs.map((tradeoff) => (
                  <li key={tradeoff}>{tradeoff}</li>
                ))}
              </ul>
              <span className="hint">Best for: {direction.bestFor}</span>
            </article>
          ))}
        </div>
      ) : null}

      {artifact.annotations?.length ? (
        <div className="design-annotations">
          <span className="section-title">Annotations</span>
          <ul>
            {artifact.annotations.map((annotation) => (
              <li key={annotation.id}>
                <strong>
                  {annotation.id} · {annotation.target}
                </strong>
                <span>{annotation.note}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      <details className="design-provenance">
        <summary>Artifact provenance · {artifact.kind} · {harness}</summary>
        <pre>{JSON.stringify(artifact.meta ?? {}, null, 2)}</pre>
      </details>
    </div>
  );
}

export function DesignReview({
  reviewId,
  onClose,
  onChanged,
}: {
  reviewId: string;
  onClose?: () => void;
  /** Notify the ticket page/board when a stage or gate changes the review. */
  onChanged?: () => void;
}) {
  const [review, setReview] = useState<DesignReviewView | null>(null);
  const [capabilities, setCapabilities] = useState<DesignCapabilityView | null>(null);
  const [selectedStage, setSelectedStage] = useState<DesignStage>("brief");
  const [selectedVersionId, setSelectedVersionId] = useState<string>("");
  const [selectedHarness, setSelectedHarness] = useState("");
  const [selectedDirection, setSelectedDirection] = useState("");
  const [notes, setNotes] = useState("");
  const [gateNote, setGateNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const applyReview = (next: DesignReviewView, keepStage?: DesignStage) => {
    setReview(next);
    const stage =
      keepStage && next.stageVersions[keepStage] !== undefined
        ? keepStage
        : next.awaitingGate
          ? (DESIGN_GATES.find((gate) => gate.id === next.awaitingGate)?.stage ?? "brief")
          : (next.nextStage ?? next.stage);
    setSelectedStage(stage);
    const versions = next.stageVersions[stage] ?? [];
    setSelectedVersionId(versions.at(-1)?.id ?? "");
    if (stage === "directions" && next.awaitingGate === "g2") {
      setSelectedDirection(next.chosenDirectionId ?? "");
    }
  };

  const load = async () => {
    setError(null);
    const result = await fetchDesignReview(reviewId);
    if (!result.ok || !result.review) {
      setError(result.error ?? "Could not read the design review.");
      return;
    }
    applyReview(result.review);
    const caps = await fetchDesignCapabilities(result.review.projectId);
    if (caps.ok && caps.capabilities) setCapabilities(caps.capabilities);
  };

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reviewId]);

  const versions = review?.stageVersions[selectedStage] ?? [];
  const selectedVersion =
    versions.find((version) => version.id === selectedVersionId) ?? versions.at(-1) ?? null;
  const pendingGate = review
    ? DESIGN_GATES.find((gate) => gate.id === review.awaitingGate && gate.stage === selectedStage) ?? null
    : null;
  const gateStage = pendingGate?.stage ?? null;
  const gateVersion = review && gateStage ? latestVersion(review, gateStage) : null;
  const gateDirections = gateStage === "directions" ? gateVersion?.artifact.directions ?? [] : [];
  const packOffering = review?.packId
    ? capabilities?.packs.find((pack) => pack.id === review.packId) ?? null
    : null;
  const qualifiedHarnesses = useMemo(() => {
    if (!review || !capabilities) return [];
    if (packOffering) return packOffering.qualifiedHarnesses;
    return capabilities.modes.find((mode) => mode.id === review.mode)?.qualifiedHarnesses ?? [];
  }, [review, capabilities, packOffering]);
  const modeOffering = review ? capabilities?.modes.find((mode) => mode.id === review.mode) ?? null : null;

  const runStage = async () => {
    if (!review) return;
    setBusy(true);
    setError(null);
    const result = await postCommand("design.stage.run", {
      reviewId: review.id,
      stage: selectedStage,
      notes,
      ...(selectedHarness ? { harness: selectedHarness } : {}),
    });
    setBusy(false);
    if (!result.ok) {
      setError(result.error ?? "The stage could not run.");
      await load();
      return;
    }
    const next = result.result?.review as DesignReviewView | undefined;
    const version = result.result?.version as DesignVersionView | undefined;
    if (next) {
      applyReview(next, selectedStage);
      if (version) setSelectedVersionId(version.id);
      onChanged?.();
    }
    setNotes("");
    setSelectedHarness("");
  };

  const decideGate = async (decision: "approved" | "rejected") => {
    if (!review || !pendingGate || !gateVersion) return;
    setBusy(true);
    setError(null);
    const result = await postCommand("design.gate.decide", {
      reviewId: review.id,
      gate: pendingGate.id,
      decision,
      versionId: gateVersion.id,
      note: gateNote,
      ...(pendingGate.id === "g2" && decision === "approved" ? { directionId: selectedDirection } : {}),
    });
    setBusy(false);
    if (!result.ok) {
      setError(result.error ?? "The gate decision could not be recorded.");
      return;
    }
    const next = result.result?.review as DesignReviewView | undefined;
    if (next) applyReview(next);
    onChanged?.();
    setGateNote("");
  };

  if (!review) {
    return (
      <div className="design-review-surface">
        {onClose ? (
          <button className="btn tiny" onClick={onClose}>
            <I.IconChevron size={11} style={{ transform: "rotate(90deg)" }} />
            Back
          </button>
        ) : null}
        <div className="empty-note">{error ?? "Loading design review…"}</div>
      </div>
    );
  }

  const runnable = canRunStage(review, selectedStage);
  const currentVersion = selectedVersion ?? versions.at(-1) ?? null;
  const startDisabled = busy || !runnable;

  return (
    <div className="design-review-surface">
      <header className="design-review-head">
        <div className="design-review-heading">
          <div className="design-review-eyebrow">
            {onClose ? (
              <button className="btn tiny" onClick={onClose}>
                <I.IconChevron size={11} style={{ transform: "rotate(90deg)" }} />
                All reviews
              </button>
            ) : null}
            <span className={`pill ${review.status === "handed_off" ? "done" : review.status === "blocked" ? "failed" : "in_progress"}`}>
              {STATUS_LABEL[review.status]}
            </span>
            <span>{review.modeLabel}</span>
            <span>{review.packName ?? "Built-in prompts"}</span>
            <span className="faint">updated {relativeTime(review.updatedAt)}</span>
          </div>
          <h2 className="design-review-title">{review.title}</h2>
          <div className="design-review-links">
            {review.projectTaskId ? (
              <button
                className="btn tiny"
                onClick={() => {
                  onClose?.();
                  store.openProjectTask(review.projectTaskId!);
                }}
              >
                <I.IconLayers size={11} />
                {review.projectTaskTitle ?? "Ticket"}
              </button>
            ) : null}
            {review.pinnedSpecVersionId ? (
              <span className="tag">pinned spec {review.pinnedSpec?.version ?? ""}</span>
            ) : (
              <span className="tag muted">no pinned spec</span>
            )}
            {review.handoffProjectTaskId ? (
              <button
                className="btn tiny"
                onClick={() => store.openProjectTask(review.handoffProjectTaskId!)}
              >
                <I.IconArrowRight size={11} />
                Implementation ticket
              </button>
            ) : null}
          </div>
        </div>
      </header>

      <nav className="design-stage-rail" aria-label="Design review stages">
        {DESIGN_STAGES.map((stage, index) => {
          const tone = stageTone(review, stage);
          const gate = DESIGN_GATES.find((entry) => entry.stage === stage);
          const versionsForStage = review.stageVersions[stage] ?? [];
          return (
            <button
              key={stage}
              className="design-stage"
              data-tone={tone}
              data-active={selectedStage === stage}
              aria-current={selectedStage === stage ? "step" : undefined}
              onClick={() => {
                setSelectedStage(stage);
                setSelectedVersionId((review.stageVersions[stage] ?? []).at(-1)?.id ?? "");
                setSelectedHarness("");
                setError(null);
              }}
            >
              <span className="design-stage-index">{index + 1}</span>
              <span className="design-stage-body">
                <span className="design-stage-name">{DESIGN_STAGE_LABELS[stage]}</span>
                <span className="design-stage-meta">
                  {versionsForStage.length > 0
                    ? `v${versionsForStage.at(-1)?.version}${versionsForStage.at(-1)?.status === "approved" ? " · approved" : " · draft"}`
                    : tone === "locked"
                      ? "locked"
                      : "not run"}
                  {gate ? ` · ${gate.id.toUpperCase()}` : ""}
                </span>
              </span>
            </button>
          );
        })}
      </nav>

      <div className="design-review-layout">
        <section className="design-review-main">
          <div className="design-review-panel-head">
            <span>
              {DESIGN_STAGE_LABELS[selectedStage]} artifact
              {versions.length > 1 ? ` · ${versions.length} versions` : ""}
            </span>
            <span className="grow" />
            {versions.length > 0 ? (
              <select
                aria-label="Artifact version"
                value={currentVersion?.id ?? ""}
                onChange={(event) => setSelectedVersionId(event.target.value)}
              >
                {[...versions].reverse().map((version) => (
                  <option key={version.id} value={version.id}>
                    v{version.version} · {version.status} · {version.harness}
                  </option>
                ))}
              </select>
            ) : null}
          </div>

          {currentVersion ? (
            <>
              <div className="design-version-strip">
                <span className={`tag ${currentVersion.status === "approved" ? "green" : "muted"}`}>
                  {currentVersion.status}
                </span>
                <span className="mono">v{currentVersion.version}</span>
                <span>{currentVersion.harness}</span>
                <span className="faint">{currentVersion.harnessReason}</span>
              </div>
              <ArtifactView artifact={currentVersion.artifact} harness={currentVersion.harness} />
              <details className="design-prompt">
                <summary>Stage prompt recorded for this version</summary>
                <pre>{currentVersion.prompt}</pre>
              </details>
            </>
          ) : (
            <div className="design-review-empty">
              <p>No artifact yet for {DESIGN_STAGE_LABELS[selectedStage]}.</p>
              <p className="hint">
                {selectedStage === "handoff"
                  ? "Handoff becomes available after G3 approves and pins a spec."
                  : `Run ${DESIGN_STAGE_LABELS[selectedStage]} below when the prior gate is satisfied.`}
              </p>
            </div>
          )}
        </section>

        <aside className="design-review-side">
          {error ? <div className="banner">{error}</div> : null}
          {review.lastError ? <div className="banner">Last stop: {review.lastError}</div> : null}

          {pendingGate ? (
            <section className="design-gate-card">
              <div className="design-review-panel-head">
                <span>{pendingGate.label}</span>
                <span className="tag">pending</span>
              </div>
              <p className="hint">
                {pendingGate.id === "g2"
                  ? "Choose exactly one direction. The direction version becomes immutable."
                  : pendingGate.id === "g3"
                    ? `Approving pins ${DESIGN_STAGE_LABELS[pendingGate.stage]} version ${gateVersion?.version ?? ""}, attaches it to the implementation ticket, marks this design ticket done and becomes immutable.`
                    : `Approving pins ${DESIGN_STAGE_LABELS[pendingGate.stage]} version ${gateVersion?.version ?? ""}; it becomes immutable.`}
              </p>
              {gateDirections.length > 0 ? (
                <div className="design-gate-directions">
                  {gateDirections.map((direction) => (
                    <label key={direction.id} className="design-gate-direction">
                      <input
                        type="radio"
                        name="design-direction"
                        checked={selectedDirection === direction.id}
                        onChange={() => setSelectedDirection(direction.id)}
                      />
                      <span>
                        <strong>{direction.name}</strong>
                        <small>{direction.summary}</small>
                      </span>
                    </label>
                  ))}
                </div>
              ) : null}
              <textarea
                rows={3}
                value={gateNote}
                placeholder="Decision note (optional)"
                onChange={(event) => setGateNote(event.target.value)}
              />
              <div className="design-gate-actions">
                <button className="btn" disabled={busy} onClick={() => void decideGate("rejected")}>
                  Reject
                </button>
                <span className="grow" />
                <button
                  className="btn primary"
                  disabled={busy || (pendingGate.id === "g2" && !selectedDirection)}
                  onClick={() => void decideGate("approved")}
                >
                  {pendingGate.id === "g2"
                    ? "Choose direction"
                    : pendingGate.id === "g3"
                      ? "Approve, pin & attach"
                      : "Approve"}
                </button>
              </div>
            </section>
          ) : null}

          <section className="design-run-card">
            <div className="design-review-panel-head">
              <span>Run {DESIGN_STAGE_LABELS[selectedStage]}</span>
              <span className="tag">{runnable ? "ready" : "locked"}</span>
            </div>
            <p className="hint">
              Re-running creates a new version. Approved versions are never edited or replaced by drafts.
              {review.pinnedSpecVersionId && selectedStage === "spec"
                ? " A new spec draft will not move the G3 pin."
                : ""}
            </p>
            <label className="field">
              <span>Harness</span>
              <select
                aria-label="Stage harness"
                value={selectedHarness}
                disabled={!runnable || qualifiedHarnesses.length === 0}
                onChange={(event) => setSelectedHarness(event.target.value)}
              >
                <option value="">
                  Auto — project default, then first qualified
                </option>
                {qualifiedHarnesses.map((harness) => (
                  <option key={harness.adapter} value={harness.adapter}>
                    {harness.name} — {harness.reason}
                  </option>
                ))}
              </select>
            </label>
            {qualifiedHarnesses.length === 0 && modeOffering ? (
              <div className="banner">{modeOffering.reason}</div>
            ) : null}
            <label className="field">
              <span>Stage notes (optional)</span>
              <textarea
                rows={3}
                value={notes}
                disabled={!runnable}
                placeholder="Anything this run should account for"
                onChange={(event) => setNotes(event.target.value)}
              />
            </label>
            <button className="btn primary" disabled={startDisabled} onClick={() => void runStage()}>
              <I.IconPlay size={12} />
              {busy
                ? "Working…"
                : selectedStage === "handoff"
                  ? "Run handoff & create ticket"
                  : versions.length > 0
                    ? `Run new ${DESIGN_STAGE_LABELS[selectedStage]} version`
                    : `Run ${DESIGN_STAGE_LABELS[selectedStage]}`}
            </button>
            {selectedStage === "handoff" ? (
              <span className="hint">Creates exactly one planning ticket. It never starts a worker.</span>
            ) : null}
          </section>

          <section className="design-history-card">
            <div className="design-review-panel-head">
              <span>Gate history</span>
              <span className="count">{review.gates.length}</span>
            </div>
            {review.gates.length === 0 ? (
              <p className="hint">No decisions yet.</p>
            ) : (
              <ul className="design-gate-history">
                {[...review.gates].reverse().map((decision) => (
                  <li key={decision.id}>
                    <span className={`tag ${decision.decision === "approved" ? "green" : "red"}`}>
                      {decision.gate.toUpperCase()} {decision.decision}
                    </span>
                    {decision.directionId ? <span className="mono">{decision.directionId}</span> : null}
                    {decision.note ? <span className="faint">{decision.note}</span> : null}
                    <span className="faint">{relativeTime(decision.createdAt)}</span>
                  </li>
                ))}
              </ul>
            )}
          </section>

          <section className="design-history-card">
            <div className="design-review-panel-head">
              <span>Versions</span>
              <span className="count">{review.versions.length}</span>
            </div>
            <ul className="design-version-history">
              {[...review.versions].reverse().map((version) => (
                <li key={version.id}>
                  <button
                    className="design-version-row"
                    onClick={() => {
                      setSelectedStage(version.stage);
                      setSelectedVersionId(version.id);
                    }}
                  >
                    <span className="mono">{DESIGN_STAGE_LABELS[version.stage]} v{version.version}</span>
                    <span className={`tag ${version.status === "approved" ? "green" : "muted"}`}>{version.status}</span>
                    <span className="faint">{version.harness}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        </aside>
      </div>
    </div>
  );
}
