import { useEffect, useMemo, useRef, useState } from "react";
import {
  DESIGN_GATES, DESIGN_STAGES, DESIGN_STAGE_LABELS,
  type DesignArtifact, type DesignCapabilityView, type DesignGate, type DesignReviewView,
  type DesignStage, type DesignVersionView,
} from "@autopilot/contracts";
import { fetchDesignCapabilities, fetchDesignReview, postCommand, relativeTime } from "../lib/api";
import { store } from "../lib/store";
import { Markdown } from "./Markdown";
import * as I from "./icons";

function approvedGate(review: DesignReviewView, gate: DesignGate) {
  return review.gates.find(decision => decision.gate === gate && decision.decision === "approved");
}
function latestVersion(review: DesignReviewView, stage: DesignStage) { return review.stageVersions[stage]?.at(-1) ?? null; }
function canRunStage(review: DesignReviewView, stage: DesignStage) {
  if (review.status === "handed_off") return false;
  const g1 = approvedGate(review, "g1"), g2 = approvedGate(review, "g2"), g3 = approvedGate(review, "g3");
  if (stage === "brief") return !g1;
  if (stage === "critique") return Boolean(g1) && !g2;
  if (stage === "directions") return Boolean(g1 && latestVersion(review, "critique")) && !g2;
  if (stage === "spec") return Boolean(g2) && !g3;
  return Boolean(g3) && !review.handoffVersionId;
}
export function designOutputStage(review: DesignReviewView): DesignStage {
  return DESIGN_GATES.find(gate => gate.id === review.awaitingGate)?.stage
    ?? [...review.versions].reverse()[0]?.stage ?? review.nextStage ?? review.stage;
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
          referrerPolicy="no-referrer"
          className="design-html-preview"
          title={`${artifact.title} — interactive HTML prototype`}
          sandbox="allow-scripts"
          srcDoc={`<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'">${artifact.body}`}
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

export function DesignReview({ reviewId, revision, onClose, onChanged, initialReview }: {
  reviewId: string; revision?: number; onClose?: () => void; onChanged?: () => void;
  initialReview?: DesignReviewView;
}) {
  const [review, setReview] = useState<DesignReviewView | null>(initialReview ?? null);
  const [capabilities, setCapabilities] = useState<DesignCapabilityView | null>(null);
  const [stage, setStage] = useState<DesignStage>(initialReview ? designOutputStage(initialReview) : "brief");
  const [versionId, setVersionId] = useState("");
  const [compareId, setCompareId] = useState("");
  const [directionId, setDirectionId] = useState("");
  const [feedback, setFeedback] = useState("");
  const [harness, setHarness] = useState("");
  const [model, setModel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const followLatest = useRef(true);
  const alive = useRef(true);
  const apply = (next: DesignReviewView) => {
    setReview(next);
    if (followLatest.current) { setStage(designOutputStage(next)); setVersionId(""); }
  };
  useEffect(() => {
    alive.current = true;
    let cancelled = false;
    void (async () => {
      try {
        const result = await fetchDesignReview(reviewId);
        if (cancelled) return;
        if (!result.ok || !result.review) throw new Error(result.error ?? "Could not load this design.");
        apply(result.review);
        const caps = await fetchDesignCapabilities(result.review.projectId);
        if (!cancelled && caps.ok && caps.capabilities) setCapabilities(caps.capabilities);
      } catch (err) { if (!cancelled) setError(err instanceof Error ? err.message : "Could not load this design."); }
    })();
    return () => { cancelled = true; alive.current = false; };
  }, [reviewId, revision]);
  const active = review?.executions?.find(job => job.status === "queued" || job.status === "running");
  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    const timer = window.setInterval(() => {
      void fetchDesignReview(reviewId).then(result => {
        if (!cancelled && result.ok && result.review) apply(result.review);
      }).catch(() => {});
    }, 2000);
    return () => { cancelled = true; window.clearInterval(timer); };
  }, [reviewId, active?.id]);

  const versions = review?.stageVersions[stage] ?? [];
  const version = versions.find(item => item.id === versionId) ?? versions.at(-1) ?? null;
  const comparison = versions.find(item => item.id === compareId && item.id !== version?.id) ?? null;
  const gate = DESIGN_GATES.find(item => item.id === review?.awaitingGate && item.stage === stage);
  const gateVersion = review && gate ? latestVersion(review, gate.stage) : null;
  const reviewingLatest = version?.id === gateVersion?.id;
  useEffect(() => setDirectionId(""), [gateVersion?.id]);
  const runnable = review ? canRunStage(review, stage) : false;
  const qualified = useMemo(() => {
    const mode = capabilities?.modes.find(item => item.id === review?.mode);
    const pack = capabilities?.packs.find(item => item.id === review?.packId);
    return (mode?.qualifiedHarnesses ?? []).filter(item => !pack || pack.qualifiedHarnesses.some(candidate => candidate.adapter === item.adapter));
  }, [capabilities, review?.mode, review?.packId]);

  const command = async (type: string, payload: Record<string, unknown>) => {
    setBusy(true); setError(null);
    try {
      const result = await postCommand(type, payload);
      if (!alive.current) return false;
      if (!result.ok) throw new Error(result.error ?? "The design could not be updated.");
      const next = result.result?.review as DesignReviewView | undefined;
      followLatest.current = true;
      setCompareId("");
      if (next) apply(next);
      if (result.result?.continuationError) setError(String(result.result.continuationError));
      onChanged?.();
      return true;
    } catch (err) { if (alive.current) setError(err instanceof Error ? err.message : "The design could not be updated."); return false; }
    finally { if (alive.current) setBusy(false); }
  };
  const iterate = async () => {
    if (!review) return;
    const notes = version ? `Feedback on ${DESIGN_STAGE_LABELS[stage]} v${version.version} (${version.id}):\n${feedback}` : feedback;
    const ok = await command("design.stage.run", {
      reviewId,
      stage,
      notes,
      ...(harness ? { harness } : {}),
      ...(model.trim() ? { model: model.trim() } : {}),
    });
    if (ok) setFeedback("");
  };
  /**
   * Run a stage again after a failure, on the same harness and model the failed
   * execution used unless the operator changed the pickers.
   */
  const retryStage = async (failedStage: DesignStage, failedHarness: string, failedModel: string) => {
    if (!review) return;
    await command("design.stage.run", {
      reviewId,
      stage: failedStage,
      notes: "",
      ...(harness || failedHarness ? { harness: harness || failedHarness } : {}),
      ...(model.trim() || failedModel ? { model: model.trim() || failedModel } : {}),
    });
  };

  const decide = async (decision: "approved" | "rejected") => {
    if (!gate || !gateVersion || !reviewingLatest) return;
    const ok = await command("design.gate.decide", { reviewId, gate: gate.id, decision, versionId: gateVersion.id,
      note: feedback, ...(gate.id === "g2" && decision === "approved" ? { directionId } : {}) });
    if (ok) { setFeedback(""); setDirectionId(""); }
  };
  const configure = async (patch: Record<string, string | null>) => {
    if (!review?.projectTaskId) return;
    setBusy(true); setError(null);
    try {
      const result = await postCommand("projectTask.update", { taskId: review.projectTaskId, ...patch });
      if (!result.ok) throw new Error(result.error ?? "Could not change the design workflow.");
      const next = await fetchDesignReview(reviewId);
      if (alive.current && next.ok && next.review) apply(next.review);
      onChanged?.();
    } catch (err) { if (alive.current) setError(String(err)); }
    finally { if (alive.current) setBusy(false); }
  };

  if (!review) return <div className="design-review-empty" role="status">{error ?? "Loading design…"}</div>;
  const locked = busy || Boolean(active);
  const unstarted = !review.versions.length && !active;
  return <div className="design-review-surface">
    <header className="design-review-head"><div className="design-review-heading">
      <div className="design-review-eyebrow">{onClose ? <button className="btn tiny" onClick={onClose}>Back</button> : null}
        <span className={`pill ${review.status === "handed_off" ? "done" : review.status === "blocked" ? "failed" : "in_progress"}`}>{review.status === "handed_off" ? "Ready for engineering" : review.awaitingGate ? "Your review" : active ? "Designing" : "In progress"}</span>
        <span>{review.modeLabel}</span><span className="faint">{relativeTime(review.updatedAt)}</span>
      </div>
      <h1 className="design-review-title">{review.title.replace(/^Design:\s*/, "")}</h1>
      <p className="design-review-subtitle">{review.packName ?? "Built-in design workflow"}</p>
    </div></header>
    {error || review.lastError ? <div className="banner" role="alert">{error ?? review.lastError}</div> : null}
    <nav className="design-stage-rail" aria-label="Design outputs">
      {DESIGN_STAGES.map((item, index) => <button key={item} className="design-stage" data-active={stage === item} aria-current={stage === item ? "step" : undefined}
        data-tone={latestVersion(review, item)?.status === "approved" ? "approved" : canRunStage(review, item) ? "current" : "locked"}
        onClick={() => { followLatest.current = false; setStage(item); setVersionId(""); setCompareId(""); setDirectionId(""); setFeedback(""); }}>
        <span className="design-stage-index">{index + 1}</span><span className="design-stage-body"><span className="design-stage-name">{DESIGN_STAGE_LABELS[item]}</span><span className="design-stage-meta">{review.stageVersions[item].length ? `${review.stageVersions[item].length} version${review.stageVersions[item].length === 1 ? "" : "s"}` : "Upcoming"}</span></span>
      </button>)}
    </nav>
    <div className="design-review-layout">
      <section className="design-review-main" aria-label="Design output">
        <div className="design-review-panel-head"><span>{DESIGN_STAGE_LABELS[stage]}</span><span className="grow" />
          {version ? <select aria-label="Artifact version" value={version.id} onChange={e => { followLatest.current = false; setVersionId(e.target.value); setCompareId(""); setFeedback(""); }}>
            {[...versions].reverse().map(item => <option key={item.id} value={item.id}>v{item.version} · {item.status}{item.id === review.pinnedSpecVersionId ? " · pinned" : ""}</option>)}
          </select> : null}
          {versions.length > 1 ? <select aria-label="Compare with version" value={compareId} onChange={e => setCompareId(e.target.value)}><option value="">Compare…</option>{versions.filter(item => item.id !== version?.id).map(item => <option key={item.id} value={item.id}>v{item.version} · {item.status}</option>)}</select> : null}
        </div>
        {version ? <>
          <div className="design-version-strip"><span className={`tag ${version.status === "approved" ? "green" : "muted"}`}>{version.id === review.pinnedSpecVersionId ? "Pinned spec" : version.status}</span><span>Version {version.version}</span><span className="faint">{relativeTime(version.createdAt)}</span></div>
          <div className="design-output-comparison" data-comparing={Boolean(comparison)}>
            {comparison ? <article><div className="design-compare-label">Previous · v{comparison.version}</div><ArtifactView artifact={comparison.artifact} harness={comparison.harness} /></article> : null}
            <article><div className="design-compare-label">{comparison ? `Selected · v${version.version}` : ""}</div><ArtifactView artifact={version.artifact} harness={version.harness} /></article>
          </div>
          {version.notes ? <details className="design-prompt"><summary>Feedback used for this version</summary><Markdown text={version.notes} /></details> : null}
        </> : <div className="design-review-empty"><I.IconSparkles size={24} /><h2>{active ? "Your design is taking shape" : unstarted ? "Start with the problem" : "This output is coming next"}</h2><p>{active ? "The agent is preparing an output for your review. You can browse earlier versions while it works." : unstarted ? "Move this design to In Progress. The agent will formalize a brief before exploring directions with you." : "Approve the previous step to continue."}</p>{unstarted ? <div className="design-initial-brief"><Markdown text={review.brief} /></div> : null}</div>}
      </section>
      <aside className="design-review-side">
        <section className="design-feedback-card">
          <div className="design-review-panel-head"><span>{gate && reviewingLatest ? gate.decision : "Feedback & iteration"}</span></div>
          {active ? <p className="design-agent-status" role="status"><span className="dot" />{active.status === "queued" ? "Waiting for a design agent" : active.progress || "Designing…"}</p> : null}
          {gate && !reviewingLatest ? <p className="hint">You’re viewing an earlier version. Select the latest version to approve this step.</p> : null}
          {gate?.id === "g2" && reviewingLatest ? <fieldset className="design-gate-directions"><legend>Choose a direction</legend>{gateVersion?.artifact.directions?.map(direction => <label className="design-gate-direction" key={direction.id}><input type="radio" name="design-direction" value={direction.id} checked={directionId === direction.id} disabled={locked} onChange={() => setDirectionId(direction.id)} /><span><strong>{direction.name}</strong><small>{direction.summary}</small></span></label>)}</fieldset> : null}
          <label className="field"><span>{version ? `Your feedback on v${version.version}` : "Notes for the design agent"}</span><textarea rows={5} value={feedback} disabled={locked || !runnable} onChange={e => setFeedback(e.target.value)} placeholder="What works? What should change in the next iteration?" /></label>
          <button className="btn" disabled={locked || !runnable || (Boolean(version) && !feedback.trim())} onClick={() => void iterate()}><I.IconSparkles size={12} />{busy ? "Saving…" : version ? "Create next iteration" : `Create ${DESIGN_STAGE_LABELS[stage]}`}</button>
          {gate && reviewingLatest ? <><div className="design-feedback-divider" /><p className="hint">{gate.id === "g3" ? "Approve this exact spec and attach it to the feature for engineering." : "Approve when this captures the right problem and direction. The agent will continue to the next review."}</p><button className="btn primary" disabled={locked || (gate.id === "g2" && !directionId)} onClick={() => void decide("approved")}>{gate.id === "g3" ? "Approve & hand off" : gate.id === "g2" ? "Choose direction" : "Approve brief"}<I.IconArrowRight size={12} /></button><button className="btn tiny" disabled={locked || !feedback.trim()} onClick={() => void decide("rejected")}>Request changes</button></> : null}
          {review.status === "handed_off" ? <p className="hint">This design is approved. The pinned spec and all iterations stay available here.</p> : null}
        </section>
        <section className="design-history-card"><div className="design-review-panel-head"><span>Output history</span><span className="count">{review.versions.length}</span></div>
          {!review.versions.length ? <p className="hint">Every iteration will appear here.</p> : <ul className="design-version-history">{[...review.versions].reverse().map(item => <li key={item.id}><button className="design-version-row" aria-pressed={item.id === version?.id} onClick={() => { followLatest.current = false; setStage(item.stage); setVersionId(item.id); setCompareId(""); setFeedback(""); }}><span>{DESIGN_STAGE_LABELS[item.stage]} <span className="faint">v{item.version}</span></span><span className={`tag ${item.status === "approved" ? "green" : "muted"}`}>{item.id === review.pinnedSpecVersionId ? "pinned" : item.status}</span></button></li>)}</ul>}
        </section>
        <details className="design-activity-card"><summary>Agent activity & workflow <span className="faint">{active ? active.status : ""}</span></summary>
          <p className="hint">{review.packName ?? "Built-in prompts"}</p>
          {!review.versions.length ? <>
            <label className="field"><span>Design intent</span><select aria-label="Design intent" value={review.intent} disabled={locked} onChange={e => void configure({ designIntent: e.target.value })}><option value="new_feature">New feature</option><option value="iteration">Improve an existing design</option></select></label>
            <label className="field"><span>Design workflow</span><select aria-label="Design workflow" value={review.packId ?? ""} disabled={locked} onChange={e => void configure({ designPackId: e.target.value || null })}><option value="">Built-in prompts</option>{capabilities?.packs.map(pack => <option key={pack.id} value={pack.id} disabled={!pack.modes.includes(review.mode)}>{pack.name}</option>)}</select></label>
            <label className="field"><span>Design output</span><select aria-label="Design output mode" value={review.mode} disabled={locked} onChange={e => void configure({ designMode: e.target.value })}>{capabilities?.modes.map(mode => <option key={mode.id} value={mode.id} disabled={!mode.available}>{mode.label}</option>)}</select></label>
          </> : null}
          <label className="field"><span>Agent harness</span><select aria-label="Stage harness" value={harness} disabled={locked} onChange={e => { setHarness(e.target.value); setModel(""); }}><option value="">Project default</option>{qualified.map(item => <option key={item.adapter} value={item.adapter}>{item.name}</option>)}</select></label>
          <label className="field"><span>Model for this stage</span><input aria-label="Stage model" value={model} disabled={locked} placeholder={harness ? `${harness} default` : "project default"} onChange={e => setModel(e.target.value)} /></label>
          {review.executions?.map(job => <div key={job.id} className="design-activity-entry"><span>{DESIGN_STAGE_LABELS[job.stage]} · {job.harness}</span><span className="faint">{job.status} · {relativeTime(job.createdAt)}</span>{job.error ? <p>{job.error}</p> : null}{job.status === "failed" || job.status === "cancelled" ? <button className="btn tiny" disabled={busy || locked} onClick={() => void retryStage(job.stage, job.harness, job.model ?? "")}><I.IconRefresh size={11} />Re-run {DESIGN_STAGE_LABELS[job.stage]}</button> : null}</div>)}
          {version ? <details className="design-prompt"><summary>Recorded stage prompt & execution</summary><p className="hint">{version.generator} · {version.harness} · {version.harnessReason}</p><pre>{version.prompt}</pre></details> : null}
        </details>
        <details className="design-history-card"><summary>Review decisions · {review.gates.length}</summary><ul className="design-gate-history">{[...review.gates].reverse().map(decision => <li key={decision.id}><span className={`tag ${decision.decision === "approved" ? "green" : "red"}`}>{decision.gate.toUpperCase()} {decision.decision}</span>{decision.note ? <p>{decision.note}</p> : null}</li>)}</ul></details>
      </aside>
    </div>
  </div>;
}
