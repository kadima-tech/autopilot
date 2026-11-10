import { useEffect, useMemo, useRef, useState } from "react";
import {
  DESIGN_PHASES,
  DESIGN_PHASE_LABELS,
  DESIGN_STAGE_LABELS,
  DESIGN_GATES,
  designPhaseForStage,
  type DesignConversationEntry,
  type DesignReviewView,
  type DesignStage,
  type DesignVersionView,
  type DesignVisualOption,
} from "@autopilot/contracts";
import { fetchDesignReview, postCommand, relativeTime } from "../lib/api";
import { store } from "../lib/store";
import { Markdown } from "./Markdown";
import * as I from "./icons";

function approvedGate(review: DesignReviewView, gate: "g1" | "g2" | "g3") {
  return review.gates.find(decision => decision.gate === gate && decision.decision === "approved");
}
function latestVersion(review: DesignReviewView, stage: DesignStage) { return review.stageVersions[stage]?.at(-1) ?? null; }

export function designOutputStage(review: DesignReviewView): DesignStage {
  return DESIGN_GATES.find(gate => gate.id === review.awaitingGate)?.stage
    ?? [...review.versions].reverse()[0]?.stage ?? review.nextStage ?? review.stage;
}

function previewDocument(body: string): string {
  return `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'">${body}`;
}

function stageSummary(version: DesignVersionView): string {
  if (version.stage === "brief") {
    return "I wrote the discovery brief and listed the questions I need answered before drawing designs.";
  }
  if (version.stage === "directions") {
    const count = version.artifact.options?.length ?? version.artifact.directions?.length ?? 0;
    const names = (version.artifact.options ?? version.artifact.directions ?? []).map(item => item.name);
    if (count > 0) return `I worked out ${count} designs: ${names.join(", ")}. Open Designs to compare them.`;
  }
  const clean = version.artifact.body
    .replace(/^#{1,6}\s+.*$/gm, "")
    .replace(/^_.*_$/gm, "")
    .trim();
  const paragraph = clean.split(/\n\s*\n/).map(part => part.trim()).find(part => part.length > 0);
  return paragraph ? `${version.artifact.title}. ${paragraph.slice(0, 280)}${paragraph.length > 280 ? "…" : ""}` : version.artifact.title;
}

function fallbackConversation(review: DesignReviewView): DesignConversationEntry[] {
  const entries: DesignConversationEntry[] = [{
    id: "brief", role: "user", kind: "brief", body: review.brief, stage: null, versionId: null,
    createdAt: review.createdAt,
  }];
  for (const version of [...review.versions].sort((a, b) => a.createdAt.localeCompare(b.createdAt))) {
    if (version.notes.trim()) entries.push({
      id: `note-${version.id}`, role: "user", kind: "message", body: version.notes,
      stage: version.stage, versionId: version.id, createdAt: version.createdAt,
    });
    entries.push({
      id: `stage-${version.id}`, role: "agent", kind: "stage", body: stageSummary(version),
      stage: version.stage, versionId: version.id, createdAt: version.createdAt,
    });
  }
  for (const decision of review.gates) entries.push({
    id: `gate-${decision.id}`, role: "system",
    kind: decision.gate === "g2" && decision.decision === "approved" ? "handoff" : "gate",
    body: decision.decision === "approved"
      ? `${decision.gate.toUpperCase()} approved${decision.directionId ? ` — ${decision.directionId}` : ""}.${decision.note ? ` ${decision.note}` : ""}`
      : `${decision.gate.toUpperCase()} rejected.${decision.note ? ` ${decision.note}` : ""}`,
    stage: DESIGN_GATES.find(gate => gate.id === decision.gate)?.stage ?? null,
    versionId: decision.versionId, createdAt: decision.createdAt,
  });
  return entries.sort((a, b) => a.createdAt.localeCompare(b.createdAt));
}

function visualOptions(version: DesignVersionView | null): DesignVisualOption[] {
  if (!version) return [];
  if (version.artifact.options?.length) return version.artifact.options;
  if (version.artifact.directions?.length) {
    return version.artifact.directions.map(direction => ({
      id: direction.id,
      name: direction.name,
      summary: direction.summary,
      body: [
        `## ${direction.name}`,
        "",
        direction.summary,
        "",
        ...direction.tradeoffs.map(tradeoff => `- ${tradeoff}`),
        "",
        `**Best for:** ${direction.bestFor}`,
      ].join("\n"),
    }));
  }
  return [{
    id: version.id,
    name: version.artifact.title,
    summary: "This is the latest reviewed output.",
    body: version.artifact.body,
  }];
}

function ConversationEntry({ entry, onOpenDesigns }: { entry: DesignConversationEntry; onOpenDesigns: () => void }) {
  if (entry.role === "system") {
    return <div className={`design-chat-system design-chat-system-${entry.kind}`} role={entry.kind === "error" ? "alert" : "status"}>
      <span>{entry.body}</span>
    </div>;
  }
  if (entry.role === "user") {
    if (entry.kind === "brief") {
      const lead = entry.body.split("\n").find(line => line.trim())?.replace(/^#+\s*/, "") ?? "Your brief";
      return <div className="design-chat-row design-chat-row-user">
        <div className="design-chat-bubble design-chat-bubble-user design-chat-brief">
          <span className="design-chat-author">You · Brief</span>
          <strong>{lead}</strong>
          <details><summary>Read the full brief</summary><p>{entry.body}</p></details>
        </div>
      </div>;
    }
    return <div className="design-chat-row design-chat-row-user">
      <div className="design-chat-bubble design-chat-bubble-user">
        <span className="design-chat-author">You</span>
        <p>{entry.body}</p>
      </div>
    </div>;
  }
  return <div className="design-chat-row">
    <span className="design-chat-avatar"><I.IconSparkles size={13} /></span>
    <div className="design-chat-bubble">
      <span className="design-chat-author">Design agent{entry.stage ? ` · ${DESIGN_STAGE_LABELS[entry.stage]}` : ""}</span>
      <p>{entry.body}</p>
      {entry.kind === "question" ? <div className="design-chat-question"><I.IconChat size={11} /> Open questions for you</div> : null}
      {entry.stage === "directions" ? <button className="btn tiny" onClick={onOpenDesigns}>Compare the four designs <I.IconArrowRight size={11} /></button> : null}
    </div>
  </div>;
}

function DesignOptionCard({ option, index, chosen, canPick, handedOff, busy, onPick, onReference }: {
  option: DesignVisualOption; index: number; chosen: boolean; canPick: boolean; handedOff: boolean; busy: boolean;
  onPick: () => void; onReference: () => void;
}) {
  return <article className="design-option-card" data-chosen={chosen}>
    <header className="design-option-head">
      <span className="design-option-index">{index + 1}</span>
      <div className="design-option-heading"><strong>{option.name}</strong><span className="hint">{option.summary}</span></div>
      {chosen ? <span className="tag green"><I.IconCheck size={10} /> Chosen</span> : null}
    </header>
    {option.html ? <iframe
      referrerPolicy="no-referrer"
      className="design-option-preview"
      title={`${option.name} design preview`}
      sandbox="allow-scripts"
      srcDoc={previewDocument(option.html)}
    /> : option.body ? <div className="design-option-text"><Markdown text={option.body} /></div> : <div className="design-option-missing">No visual was produced for this option.</div>}
    <footer className="design-option-foot">
      <button className="btn tiny" onClick={onReference} title="Put this design's id in the conversation box">Reference in chat</button>
      <button className="btn primary tiny" disabled={!canPick || chosen || handedOff || busy} onClick={onPick}>
        {handedOff ? (chosen ? "Chosen" : "Not chosen") : chosen ? "Chosen" : "Choose this design"}
      </button>
    </footer>
  </article>;
}

export function DesignReview({ reviewId, revision, onClose, onChanged, initialReview }: {
  reviewId: string; revision?: number; onClose?: () => void; onChanged?: () => void;
  initialReview?: DesignReviewView;
}) {
  const [review, setReview] = useState<DesignReviewView | null>(initialReview ?? null);
  const [feedback, setFeedback] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [earlierSetId, setEarlierSetId] = useState("");
  const alive = useRef(true);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const tab = store.state.designTab ?? "conversation";

  const apply = (next: DesignReviewView) => setReview(next);
  const setTab = (next: "conversation" | "designs") => store.set({ designTab: next });

  useEffect(() => {
    alive.current = true;
    let cancelled = false;
    void (async () => {
      try {
        const result = await fetchDesignReview(reviewId);
        if (cancelled) return;
        if (!result.ok || !result.review) throw new Error(result.error ?? "Could not load this design.");
        apply(result.review);
      } catch (err) { if (!cancelled) setError(err instanceof Error ? err.message : "Could not load this design."); }
    })();
    return () => { cancelled = true; alive.current = false; };
  }, [reviewId, revision]);

  const active = review?.executions?.find(job => job.status === "queued" || job.status === "running") ?? null;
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

  // The transcript grows from the bottom; keep the newest reply visible without
  // fighting a reviewer who scrolled up to read an earlier turn.
  useEffect(() => {
    const node = scrollRef.current;
    if (node) node.scrollTop = node.scrollHeight;
  }, [review?.conversation?.length, active?.progress, tab]);

  const directionVersions = review?.stageVersions.directions ?? [];
  const latestDirections = directionVersions.at(-1) ?? null;
  const shownDirections = directionVersions.find(version => version.id === earlierSetId) ?? latestDirections;
  const options = useMemo(() => visualOptions(shownDirections), [shownDirections]);
  const latestSpec = review ? latestVersion(review, "spec") : null;
  const conversation = review ? (review.conversation?.length ? review.conversation : fallbackConversation(review)) : [];
  const chosenId = review?.chosenDirectionId ?? null;
  const handedOff = review?.status === "handed_off";
  const currentSet = Boolean(shownDirections && latestDirections && shownDirections.id === latestDirections.id);
  const canPick = Boolean(currentSet && !chosenId && !handedOff && !active && !busy);
  const pendingGate = review?.awaitingGate ?? null;
  const phase = pendingGate === "g2" || (review && ["directions", "spec", "handoff"].includes(review.stage)) ? "designs" : "discovery";
  const currentPhase = handedOff ? "handoff" : phase;
  const locked = busy || Boolean(active) || handedOff;

  const picks = () => {
    const harness = store.state.designHarness?.trim();
    const model = store.state.designModel?.trim();
    return { ...(harness ? { harness } : {}), ...(model ? { model } : {}) };
  };

  const sendCommand = async (type: string, payload: Record<string, unknown>) => {
    const result = await postCommand(type, payload);
    if (!result.ok) throw new Error(result.error ?? "The design could not be updated.");
    const next = result.result?.review as DesignReviewView | undefined;
    if (next && alive.current) apply(next);
    if (result.result?.continuationError) setError(String(result.result.continuationError));
    onChanged?.();
    return next ?? null;
  };

  const refreshReview = async (): Promise<DesignReviewView | null> => {
    const result = await fetchDesignReview(reviewId);
    if (result.ok && result.review) { apply(result.review); return result.review; }
    return null;
  };

  const waitForIdle = async (): Promise<DesignReviewView | null> => {
    for (let attempt = 0; attempt < 200; attempt++) {
      const next = await refreshReview();
      if (!next) return null;
      const running = next.executions?.some(job => job.status === "queued" || job.status === "running");
      if (!running) return next;
      await new Promise(resolve => window.setTimeout(resolve, 1500));
    }
    return null;
  };

  const runAction = async (type: string, payload: Record<string, unknown>) => {
    setBusy(true); setError(null);
    try { await sendCommand(type, payload); }
    catch (err) { setError(err instanceof Error ? err.message : "The design could not be updated."); }
    finally { setBusy(false); }
  };

  /**
   * Discovery is three control-plane stages but one review activity.
   *
   * The studio starts the brief, approves it on the reviewer's behalf and keeps
   * the agent moving through critique and designs until the four options are
   * ready. The user can interject at any point with the composer, which becomes
   * the notes for the next stage. If a run fails, the last error and a retry
   * button keep the failure visible instead of silently looping.
   */
  const startDiscovery = async () => {
    if (!review) return;
    setBusy(true); setError(null);
    try {
      let current: DesignReviewView | null = review;
      const notes = feedback.trim();
      if (!current.versions.length) {
        current = await sendCommand("design.stage.run", {
          reviewId, stage: current.nextStage ?? "brief", notes, ...picks(),
        });
        current = current ? await waitForIdle() : await refreshReview();
        if (notes) setFeedback("");
      }
      for (let step = 0; step < 10 && current; step++) {
        if (current.status === "handed_off" || current.lastError || current.awaitingGate === "g2") break;
        if (current.awaitingGate === "g1") {
          const brief = latestVersion(current, "brief");
          if (!brief) break;
          await sendCommand("design.gate.decide", {
            reviewId, gate: "g1", decision: "approved", versionId: brief.id,
            note: notes || "Brief approved so discovery can continue to the designs.",
          });
          current = await waitForIdle();
          continue;
        }
        if (current.awaitingGate === "g3") break;
        const stage = current.nextStage;
        if (!stage || stage === "spec" || stage === "handoff") break;
        current = await sendCommand("design.stage.run", { reviewId, stage, notes, ...picks() });
        current = current ? await waitForIdle() : await refreshReview();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "Discovery could not finish.");
    } finally { setBusy(false); }
  };

  const sendMessage = async () => {
    if (!review || !feedback.trim()) return;
    setBusy(true); setError(null);
    try {
      await sendCommand("design.message.send", { reviewId, text: feedback.trim(), ...picks() });
      setFeedback("");
    } catch (err) {
      setError(err instanceof Error ? err.message : "The agent could not read this message.");
    } finally { setBusy(false); }
  };

  const pick = async (option: DesignVisualOption) => {
    setBusy(true); setError(null);
    try {
      await sendCommand("design.design.pick", { reviewId, optionId: option.id, note: `Picked ${option.name}.` });
      setTab("designs");
    } catch (err) {
      setError(err instanceof Error ? err.message : "The design could not be handed off.");
    } finally { setBusy(false); }
  };

  const referenceInChat = (option: DesignVisualOption) => {
    setFeedback(`About ${option.name} (${option.id}): `);
    setTab("conversation");
    window.setTimeout(() => composerRef.current?.focus(), 0);
  };

  const retryDiscovery = async () => {
    if (!review) return;
    const stage = review.nextStage ?? "brief";
    await runAction("design.stage.run", { reviewId, stage, notes: feedback, ...picks() });
  };

  if (!review) return <div className="design-studio-loading" role="status">{error ?? "Loading design…"}</div>;

  const modeLabel = review.modeLabel;
  const designCount = options.length;
  const showEarlier = Boolean(earlierSetId && latestDirections && earlierSetId !== latestDirections.id);

  return <div className="design-studio-surface">
    <header className="design-studio-header">
      <div className="design-studio-titleblock">
        <div className="design-studio-eyebrow">
          {onClose ? <button className="btn tiny" onClick={onClose}>Back</button> : null}
          <span className={`pill ${handedOff ? "done" : review.status === "blocked" ? "failed" : pendingGate === "g2" ? "in_review" : "in_progress"}`}>
            {handedOff ? "Ready for engineering" : pendingGate === "g2" ? "Pick a design" : active ? "Designing" : review.status === "blocked" ? "Blocked" : "Discovery"}
          </span>
          <span>{modeLabel}</span>
          {review.packName ? <span className="faint">{review.packName}</span> : null}
          <span className="faint">{relativeTime(review.updatedAt)}</span>
        </div>
        <h1 className="design-studio-title">{review.title.replace(/^Design:\s*/, "")}</h1>
        <div className="design-studio-links">
          {review.designForTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(review.designForTaskId!)}>Feature ticket <I.IconArrowRight size={11} /></button> : null}
          {review.handoffProjectTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(review.handoffProjectTaskId!)}>Implementation ticket <I.IconArrowRight size={11} /></button> : null}
          {latestSpec ? <button className="btn tiny" onClick={() => { setTab("designs"); setEarlierSetId(""); }}>Latest output · {latestSpec.status}</button> : null}
        </div>
      </div>
      <nav className="design-phase-rail" aria-label="Design phases">
        {DESIGN_PHASES.map((item, index) => <button key={item} className="design-phase" data-active={currentPhase === item}
          aria-current={currentPhase === item ? "step" : undefined}
          onClick={() => store.set({ designTab: item === "discovery" ? "conversation" : "designs" })}>
          <span className="design-phase-index">{index + 1}</span>
          <span>{DESIGN_PHASE_LABELS[item]}</span>
        </button>)}
      </nav>
    </header>

    {error || review.lastError ? <div className="banner design-studio-banner" role="alert">
      <span>{error ?? review.lastError}</span>
      {review.lastError && !active ? <button className="btn tiny" disabled={busy} onClick={() => void retryDiscovery()}>Try again</button> : null}
    </div> : null}

    <div className="design-studio-tabs" role="tablist" aria-label="Design view">
      <button role="tab" aria-selected={tab === "conversation"} data-active={tab === "conversation"} onClick={() => setTab("conversation")}>
        <I.IconChat size={13} /> Conversation
        {active ? <span className="dot" /> : null}
      </button>
      <button role="tab" aria-selected={tab === "designs"} data-active={tab === "designs"} onClick={() => setTab("designs")}>
        <I.IconImage size={13} /> Designs <span className="count">{designCount || latestSpec ? designCount || 1 : 0}</span>
      </button>
      <span className="grow" />
      <span className="hint">{tab === "conversation" ? "Talk it through; the agent turns each reply into a reviewable output." : "Compare the options, reference an earlier set in chat, or pick one to hand off."}</span>
    </div>

    <div className="design-studio-body">
      {tab === "conversation" ? <section className="design-chat" aria-label="Design conversation">
        <div className="design-chat-scroll" ref={scrollRef}>
          {!conversation.length && !active ? <div className="design-chat-welcome">
            <I.IconSparkles size={24} />
            <h2>Start with the problem, not the pixels.</h2>
            <p>The design agent will work out the brief, challenge its own assumptions and come back with four visual designs. Answer its questions here whenever something is unclear.</p>
            <button className="btn primary" disabled={busy} onClick={() => void startDiscovery()}><I.IconPlay size={12} /> Start discovery</button>
          </div> : null}
          {conversation.map(entry => <ConversationEntry key={entry.id} entry={entry} onOpenDesigns={() => setTab("designs")} />)}
          {active ? <div className="design-chat-row" role="status">
            <span className="design-chat-avatar"><I.IconRunning size={13} /></span>
            <div className="design-chat-bubble design-chat-bubble-active">
              <span className="design-chat-author">Design agent · {DESIGN_STAGE_LABELS[active.stage]}</span>
              <p>{active.status === "queued" ? "Waiting for a design runtime…" : active.progress || "Working on the next output…"}</p>
              <span className="design-chat-typing" aria-hidden="true"><i /><i /><i /></span>
            </div>
          </div> : null}
          {pendingGate === "g1" && !active ? <div className="design-chat-next">
            <p>The brief is ready. Continue to the critique and the four designs when you are happy with it.</p>
            <button className="btn primary" disabled={busy} onClick={() => void startDiscovery()}>Approve brief & continue</button>
          </div> : null}
          {pendingGate === "g3" && latestSpec && !active ? <div className="design-chat-next">
            <p>This design is ready to hand off with the pinned spec v{latestSpec.version}.</p>
            <button className="btn primary" disabled={busy} onClick={() => void runAction("design.gate.decide", {
              reviewId, gate: "g3", decision: "approved", versionId: latestSpec.id, note: feedback || "Approved in the studio.",
            })}>Approve & hand off <I.IconArrowRight size={11} /></button>
          </div> : null}
          {!active && !conversation.length ? <div className="design-chat-welcome design-chat-welcome-compact">
            <p>Send the agent a note to begin, or start discovery with its default read of the brief.</p>
          </div> : null}
        </div>
      </section> : <section className="design-gallery" aria-label="Design options">
        {handedOff ? <div className="design-handoff-banner">
          <I.IconCheck size={14} />
          <div><strong>Handed off.</strong> {review.pinnedSpec ? `Pinned ${review.pinnedSpec.artifact.title} (v${review.pinnedSpec.version}).` : "The chosen design is pinned to the implementation ticket."} The design ticket is done; engineering starts separately.</div>
          {review.handoffProjectTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(review.handoffProjectTaskId!)}>Open implementation ticket</button> : null}
        </div> : null}

        {shownDirections ? <>
          <div className="design-gallery-head">
            <div>
              <span className="section-title">Design options</span>
              <p className="hint">{handedOff ? "The chosen design is pinned. Earlier sets stay available for reference." : currentSet ? "Four visual directions. Pick one to hand it to engineering." : "You are looking at an earlier set. Reference it in chat or return to the latest options."}</p>
            </div>
            <span className="grow" />
            {showEarlier ? <button className="btn tiny" onClick={() => setEarlierSetId("")}>Back to latest</button> : null}
            {directionVersions.length > 1 ? <select aria-label="Design set version" value={shownDirections.id} onChange={event => setEarlierSetId(event.target.value)}>
              {[...directionVersions].reverse().map(version => <option key={version.id} value={version.id}>v{version.version} · {version.status}{version.id === latestDirections?.id ? " · latest" : ""}</option>)}
            </select> : null}
          </div>
          <div className="design-option-grid" data-count={Math.max(options.length, 1)}>
            {options.map((option, index) => <DesignOptionCard key={option.id} option={option} index={index}
              chosen={chosenId === option.id} canPick={canPick} handedOff={handedOff} busy={busy}
              onPick={() => void pick(option)} onReference={() => referenceInChat(option)} />)}
          </div>
          {options.length < 4 ? <p className="hint design-gallery-note">This set has {options.length} option{options.length === 1 ? "" : "s"}; the default workflow asks the agent for four. Sending feedback regenerates a full set.</p> : null}
          <div className="design-gallery-meta">
            <span>Set v{shownDirections.version} · {relativeTime(shownDirections.createdAt)} · {shownDirections.harness || "built-in"}</span>
          </div>
          {directionVersions.length > 1 ? <section className="design-iteration-list">
            <div className="design-review-panel-head"><span>Earlier design sets</span><span className="count">{directionVersions.length}</span></div>
            <div className="design-iteration-rows">
              {[...directionVersions].reverse().map(version => <button key={version.id} className="design-iteration-row" aria-pressed={version.id === shownDirections.id}
                onClick={() => setEarlierSetId(version.id)}>
                <span>Set {version.version} <span className="faint">· {relativeTime(version.createdAt)}</span></span>
                <span className="design-iteration-names">{(version.artifact.options ?? version.artifact.directions ?? []).map(item => item.name).join(" · ")}</span>
                <span className={`tag ${version.status === "approved" ? "green" : "muted"}`}>{version.id === latestDirections?.id ? "latest" : version.status}</span>
              </button>)}
            </div>
          </section> : null}
        </> : latestSpec ? <div className="design-current-output">
          <div className="design-gallery-head"><div><span className="section-title">Current design output</span><p className="hint">This review predates the four-option gallery; its latest output is shown here.</p></div></div>
          {latestSpec.artifact.format === "html" ? <iframe referrerPolicy="no-referrer" className="design-option-preview design-current-preview"
            title={`${latestSpec.artifact.title} preview`} sandbox="allow-scripts" srcDoc={previewDocument(latestSpec.artifact.body)} />
            : <div className="design-option-text"><Markdown text={latestSpec.artifact.body} /></div>}
          {latestSpec.artifact.annotations?.length ? <div className="design-annotations"><span className="section-title">Annotations</span><ul>
            {latestSpec.artifact.annotations.map(annotation => <li key={annotation.id}><strong>{annotation.id} · {annotation.target}</strong><span>{annotation.note}</span></li>)}
          </ul></div> : null}
        </div> : <div className="design-gallery-empty">
          <I.IconImage size={26} />
          <h2>{active ? "The agent is drawing the options" : "No designs yet"}</h2>
          <p>{active ? "Four visual directions will appear here when the agent finishes. You can keep talking in Conversation meanwhile." : "Start discovery and the agent will work out the brief, challenge it and come back with four visual designs."}</p>
          {!active ? <button className="btn primary" disabled={busy} onClick={() => void startDiscovery()}><I.IconPlay size={12} /> Start discovery</button> : null}
        </div>}
      </section>}
    </div>

    <footer className="design-composer">
      <textarea ref={composerRef} aria-label="Message the design agent" rows={2} value={feedback}
        disabled={locked} placeholder={handedOff ? "This design is handed off. Start a new design to keep iterating."
          : pendingGate === "g2" ? "Want different options? Describe what should change and the agent will redraw all four."
            : "Reply to the design agent — answer a question, add context or ask for another pass…"}
        onChange={event => setFeedback(event.target.value)}
        onKeyDown={event => {
          if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) { event.preventDefault(); void sendMessage(); }
        }} />
      <div className="design-composer-actions">
        <span className="hint">{active ? `${active.status === "queued" ? "Queued" : "Working"} · ${DESIGN_STAGE_LABELS[active.stage]}` : pendingGate === "g2" ? "Feedback replaces the four options" : "⌘↵ to send"}</span>
        <span className="grow" />
        {!review.versions.length ? <button className="btn" disabled={busy} onClick={() => void startDiscovery()}><I.IconPlay size={12} /> Start discovery</button> : null}
        <button className="btn primary" disabled={locked || !feedback.trim()} onClick={() => void sendMessage()}><I.IconArrowRight size={12} /> {pendingGate === "g2" ? "Send & redraw" : "Send"}</button>
      </div>
    </footer>
  </div>;
}
