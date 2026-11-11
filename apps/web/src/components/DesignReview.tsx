import { useEffect, useMemo, useRef, useState } from "react";
import {
  DESIGN_PHASES,
  DESIGN_PHASE_LABELS,
  DESIGN_STAGE_LABELS,
  DESIGN_GATES,
  HARNESS_DEFAULT_MODEL,
  PROJECT_TASK_STATUSES,
  type DesignConversationEntry,
  type DesignReviewView,
  type DesignStage,
  type DesignVersionView,
  type DesignVisualOption,
  type CommandType,
  type ProjectTaskSummary,
} from "@autopilot/contracts";
import type { CommandPayloadInput } from "@autopilot/contracts/command-payload";
import { fetchDesignReview, postCommand, relativeTime } from "../lib/api";
import { catalogForAdapter, modelSupport } from "../lib/models";
import { store } from "../lib/store";
import { clampPaneWidth } from "../lib/paneLayout";
import { DesignAgentChoice } from "./DesignAgentChoice";
import { DesignGroundingPanel } from "./DesignGroundingPanel";
import { Markdown } from "./Markdown";
import { PaneResizer } from "./PaneResizer";
import {
  DesignProposalViewer,
  designPreviewDocument,
  designProposalFromOption,
  designProposalFromVersion,
  type DesignProposal,
} from "./DesignProposalViewer";
import * as I from "./icons";

const CANVAS_MIN = 300;
const CANVAS_MAX = 560;
const CANVAS_DEFAULT = 420;
const CANVAS_STORAGE_KEY = "autopilot.design-canvas-width";

type CanvasTab = "options" | "current" | "brief" | "spec";

function readCanvasWidth(): number {
  if (typeof window === "undefined") return CANVAS_DEFAULT;
  try {
    const raw = Number(window.localStorage.getItem(CANVAS_STORAGE_KEY));
    return Number.isFinite(raw) && raw > 0 ? raw : CANVAS_DEFAULT;
  } catch {
    return CANVAS_DEFAULT;
  }
}

function latestVersion(review: DesignReviewView, stage: DesignStage) { return review.stageVersions[stage]?.at(-1) ?? null; }

export function designOutputStage(review: DesignReviewView): DesignStage {
  return DESIGN_GATES.find(gate => gate.id === review.awaitingGate)?.stage
    ?? [...review.versions].reverse()[0]?.stage ?? review.nextStage ?? review.stage;
}

function stageSummary(version: DesignVersionView): string {
  if (version.stage === "brief") {
    return "I wrote the discovery brief and listed the questions I need answered before drawing designs.";
  }
  if (version.stage === "directions") {
    const count = version.artifact.options?.length ?? version.artifact.directions?.length ?? 0;
    const names = (version.artifact.options ?? version.artifact.directions ?? []).map(item => item.name);
    if (count > 0) return `I worked out ${count} designs: ${names.join(", ")}. The canvas has the previews.`;
  }
  // HTML prototypes are not prose. Keep the raw document in the Spec tab and
  // give the transcript a readable summary instead of dumping markup into it.
  if (version.artifact.format === "html") {
    return `${version.artifact.title}. The interactive prototype is ready in the Spec tab of the canvas.`;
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

/**
 * Older transcript rows were projected from artifact bodies before HTML was
 * summarized. Keep the raw document in the Spec tab and render prose here.
 */
function conversationBody(entry: DesignConversationEntry): string {
  if (entry.role === "agent" && entry.stage === "spec" && /<!doctype\s+html/i.test(entry.body)) {
    return `${DESIGN_STAGE_LABELS[entry.stage ?? "spec"]} output. The interactive prototype is ready in the Spec tab of the canvas.`;
  }
  return entry.body;
}

function ConversationEntry({ entry, onOpenCanvas }: { entry: DesignConversationEntry; onOpenCanvas: () => void }) {
  if (entry.role === "system") {
    return <div className={`design-system-note design-system-note-${entry.kind}`} role={entry.kind === "error" ? "alert" : "status"}>
      <span>{entry.body}</span>
    </div>;
  }
  if (entry.role === "user") {
    const lead = entry.body.split("\n").find(line => line.trim())?.replace(/^#+\s*/, "") ?? "Your brief";
    return <div className="planning-user-message design-user-message">
      <span className="design-message-meta">You{entry.kind === "brief" ? " · Brief" : ""}</span>
      {entry.kind === "brief" ? <>
        <p>{lead}</p>
        <details><summary>Read the full brief</summary><Markdown text={entry.body} /></details>
      </> : <p>{entry.body}</p>}
    </div>;
  }
  return <div className="planning-agent-message design-agent-message">
    <span className="planning-message-label">DESIGN AGENT{entry.stage ? ` · ${DESIGN_STAGE_LABELS[entry.stage].toUpperCase()}` : ""}</span>
    <div className="design-agent-text"><Markdown text={conversationBody(entry)} /></div>
    {entry.kind === "question" ? <div className="design-question"><I.IconChat size={11} /> Open questions for you</div> : null}
    {entry.stage === "directions" ? <button className="btn tiny" onClick={onOpenCanvas}>Open the design canvas <I.IconArrowRight size={11} /></button> : null}
  </div>;
}

function CanvasOption({ option, index, chosen, canPick, handedOff, busy, onPick, onReference, onExpand }: {
  option: DesignVisualOption; index: number; chosen: boolean; canPick: boolean; handedOff: boolean; busy: boolean;
  onPick: () => void; onReference: () => void; onExpand: () => void;
}) {
  return <article className="design-canvas-option" data-chosen={chosen}>
    <div className="design-canvas-preview-wrap">
      {option.html ? <iframe
        referrerPolicy="no-referrer"
        loading="lazy"
        className="design-canvas-preview"
        title={`${option.name} design preview`}
        sandbox="allow-scripts"
        srcDoc={designPreviewDocument(option.html)}
      /> : option.body ? <div className="design-canvas-philosophy" aria-hidden="true"><i /><i /><i /></div> : <div className="design-canvas-missing">No visual</div>}
      <button type="button" className="design-proposal-open" aria-label={`Open ${option.name} full screen`} title="Open full screen" onClick={onExpand}>
        <I.IconExpand size={11} /> Full screen
      </button>
    </div>
    <div className="design-canvas-option-body">
      <strong>{option.name}</strong>
      <p>{option.summary}</p>
    </div>
    <footer className="design-canvas-option-foot">
      <span className="design-option-index">{index + 1}</span>
      <button className="btn tiny" onClick={onReference} title="Reference this design in the conversation">Reference</button>
      <button className="btn tiny primary" disabled={!canPick || chosen || handedOff || busy} onClick={onPick}>
        {handedOff ? (chosen ? "Chosen" : "Not chosen") : chosen ? "Chosen" : "Choose"}
      </button>
    </footer>
  </article>;
}

function DesignOptionCard({ option, index, chosen, canPick, handedOff, busy, onPick, onReference, onExpand }: {
  option: DesignVisualOption; index: number; chosen: boolean; canPick: boolean; handedOff: boolean; busy: boolean;
  onPick: () => void; onReference: () => void; onExpand: () => void;
}) {
  return <article className="design-option-card" data-chosen={chosen}>
    <header className="design-option-head">
      <span className="design-option-index">{index + 1}</span>
      <div className="design-option-heading"><strong>{option.name}</strong><span className="hint">{option.summary}</span></div>
      {chosen ? <span className="tag green"><I.IconCheck size={10} /> Chosen</span> : null}
    </header>
    <div className="design-option-preview-wrap">
      {option.html ? <iframe
        referrerPolicy="no-referrer"
        className="design-option-preview"
        title={`${option.name} design preview`}
        sandbox="allow-scripts"
        srcDoc={designPreviewDocument(option.html)}
      /> : option.body ? <div className="design-option-text"><Markdown text={option.body} /></div> : <div className="design-option-missing">No visual was produced for this option.</div>}
      <button type="button" className="design-proposal-open" aria-label={`Open ${option.name} full screen`} title="Open full screen" onClick={onExpand}>
        <I.IconExpand size={11} /> Full screen
      </button>
    </div>
    <footer className="design-option-foot">
      <button className="btn tiny" onClick={onReference} title="Put this design's id in the conversation box">Reference in chat</button>
      <button className="btn primary tiny" disabled={!canPick || chosen || handedOff || busy} onClick={onPick}>
        {handedOff ? (chosen ? "Chosen" : "Not chosen") : chosen ? "Chosen" : "Choose this design"}
      </button>
    </footer>
  </article>;
}

export function DesignReview({ reviewId, revision, onChanged, initialReview, ticket }: {
  reviewId: string; revision?: number; onChanged?: () => void;
  initialReview?: DesignReviewView;
  /** The design ticket, when the review is opened from the Design workspace. */
  ticket?: ProjectTaskSummary;
}) {
  const [review, setReview] = useState<DesignReviewView | null>(initialReview ?? null);
  const [feedback, setFeedback] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [earlierSetId, setEarlierSetId] = useState("");
  const [canvasTab, setCanvasTab] = useState<CanvasTab>("options");
  const [galleryOpen, setGalleryOpen] = useState(false);
  const [expandedProposal, setExpandedProposal] = useState<DesignProposal | null>(null);
  const [canvasWidth, setCanvasWidth] = useState(readCanvasWidth);
  const [roomWidth, setRoomWidth] = useState(0);
  const alive = useRef(true);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const roomRef = useRef<HTMLDivElement | null>(null);
  const tab = store.state.designTab ?? "conversation";

  const apply = (next: DesignReviewView) => setReview(next);
  const setTab = (next: "conversation" | "history") => store.set({ designTab: next });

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

  // The canvas is a real split pane. Measure the room so the drag range and the
  // rendered width agree on narrow windows instead of letting the canvas win.
  useEffect(() => {
    const node = roomRef.current;
    if (!node) return;
    const measure = () => setRoomWidth(node.getBoundingClientRect().width);
    measure();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    }
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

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
  const shownSpec = review?.pinnedSpec ?? latestSpec;
  const conversation = review ? (review.conversation?.length ? review.conversation : fallbackConversation(review)) : [];
  const chosenId = review?.chosenDirectionId ?? null;
  const handedOff = review?.status === "handed_off";
  const currentSet = Boolean(shownDirections && latestDirections && shownDirections.id === latestDirections.id);
  const canPick = Boolean(currentSet && !chosenId && !handedOff && !active && !busy);
  const pendingGate = review?.awaitingGate ?? null;
  const phase = pendingGate === "g2" || (review && ["directions", "spec", "handoff"].includes(review.stage)) ? "designs" : "discovery";
  const currentPhase = handedOff ? "handoff" : phase;
  const locked = busy || Boolean(active) || handedOff;

  const maxCanvas = Math.max(CANVAS_MIN, Math.min(CANVAS_MAX, roomWidth > 0 ? roomWidth - 320 : CANVAS_MAX));
  const safeCanvasWidth = clampPaneWidth(canvasWidth, CANVAS_MIN, maxCanvas);
  const setCanvas = (next: number) => {
    const clamped = Math.round(clampPaneWidth(next, CANVAS_MIN, maxCanvas));
    setCanvasWidth(clamped);
    try { window.localStorage.setItem(CANVAS_STORAGE_KEY, String(clamped)); } catch { /* local preference only */ }
  };
  const openOption = (option: DesignVisualOption) => setExpandedProposal(designProposalFromOption(option));
  const openVersion = (version: DesignVersionView) => setExpandedProposal(designProposalFromVersion(version));
  const openStage = (next: "discovery" | "designs" | "handoff") => {
    setTab("conversation");
    setCanvasTab(next === "designs" ? "options" : next === "handoff" ? "spec" : "brief");
  };

  const picks = () => {
    const harness = store.state.designHarness?.trim();
    // A concrete harness always carries an explicit model. If the saved
    // preference predates this control, send the labelled harness-default
    // sentinel rather than leaving the server to infer one.
    const model = store.state.designModel?.trim() || (harness ? HARNESS_DEFAULT_MODEL : "");
    return { ...(harness ? { harness } : {}), ...(model ? { model } : {}) };
  };
  // A saved design model that the chosen harness no longer reports blocks a
  // start, exactly like the server's validation. The alternatives live in the
  // harness rail's picker; this guard keeps the failure visible and explicit.
  const selectedDesignHarness = store.state.designHarness?.trim() ?? "";
  const selectedDesignModel = store.state.designModel?.trim() ?? "";
  const designModelState =
    selectedDesignHarness && selectedDesignModel
      ? modelSupport(selectedDesignHarness, selectedDesignModel, catalogForAdapter(store.state, selectedDesignHarness))
      : null;
  const designModelBlocked = designModelState?.state === "unsupported";
  const checkDesignModel = () => {
    if (!designModelBlocked) return true;
    setError(designModelState?.message ?? "Choose a model the design harness currently reports.");
    return false;
  };

  const sendCommand = async <T extends CommandType>(type: T, payload: CommandPayloadInput<T>) => {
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

  const runAction = async <T extends CommandType>(type: T, payload: CommandPayloadInput<T>) => {
    if (!checkDesignModel()) return;
    setBusy(true); setError(null);
    try { await sendCommand(type, payload); }
    catch (err) { setError(err instanceof Error ? err.message : "The design could not be updated."); }
    finally { setBusy(false); }
  };

  /**
   * Discovery is three control-plane stages but one review activity.
   *
   * The workspace starts the brief, approves it on the reviewer's behalf and
   * keeps the agent moving through critique and designs until the four options
   * are ready. The user can interject at any point with the composer, which
   * becomes the notes for the next stage. If a run fails, the last error and a
   * retry button keep the failure visible instead of silently looping.
   */
  const startDiscovery = async () => {
    if (!review) return;
    if (!checkDesignModel()) return;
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
    if (!checkDesignModel()) return;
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
      setGalleryOpen(false);
      setCanvasTab("spec");
    } catch (err) {
      setError(err instanceof Error ? err.message : "The design could not be handed off.");
    } finally { setBusy(false); }
  };

  const referenceInChat = (option: DesignVisualOption) => {
    setFeedback(`About ${option.name} (${option.id}): `);
    setGalleryOpen(false);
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
  const spec = shownSpec;
  const grounding = review.grounding ?? null;
  const currentState =
    shownSpec?.artifact.currentState ??
    shownDirections?.artifact.currentState ??
    [...review.versions].reverse().find((version) => version.artifact.currentState)?.artifact.currentState ??
    null;

  return <div className="design-room" ref={roomRef}
    style={{ gridTemplateColumns: `minmax(0, 1fr) var(--splitter-width) ${safeCanvasWidth}px` }}>
    <section className="design-conversation" id="design-conversation">
      <header className="detail-head">
        <div className="detail-title-row">
          <div className="grow">
            <div className="detail-title">{review.title.replace(/^Design:\s*/, "")}</div>
            <div className="detail-sub">
              <span className={`pill ${handedOff ? "done" : review.status === "blocked" ? "failed" : pendingGate === "g2" ? "in_review" : "in_progress"}`}>
                {handedOff ? "Ready for engineering" : pendingGate === "g2" ? "Pick a design" : active ? "Designing" : review.status === "blocked" ? "Blocked" : "Discovery"}
              </span>
              <span>{modeLabel}</span>
              {review.designForTaskTitle ? <span>For “{review.designForTaskTitle}”</span> : null}
              <span>{relativeTime(review.updatedAt)}</span>
              {ticket ? <>
                <select aria-label="Design ticket status" value={ticket.status} onChange={event => void store.reorderProjectTask(ticket.id, event.target.value as typeof ticket.status, undefined, undefined, "status_edit")}>{PROJECT_TASK_STATUSES.map(status => <option key={status} value={status}>{status.replaceAll("_", " ")}</option>)}</select>
                <button className="btn tiny" onClick={() => store.set({ projectTaskEditId: ticket.id })}>Edit ticket</button>
              </> : null}
            </div>
            <div className="design-flow-stages" aria-label="Design phases">
              {DESIGN_PHASES.map((item, index) => <span key={item} className="design-flow-stage-wrap">
                {index > 0 ? <span className="design-flow-stage-line" aria-hidden="true" /> : null}
                <button className="design-flow-stage" data-active={currentPhase === item}
                  data-done={DESIGN_PHASES.indexOf(currentPhase) > index}
                  aria-current={currentPhase === item ? "step" : undefined}
                  onClick={() => openStage(item)}>
                  <b>{DESIGN_PHASES.indexOf(currentPhase) > index ? <I.IconCheck size={7} /> : index + 1}</b>
                  {DESIGN_PHASE_LABELS[item]}
                </button>
              </span>)}
            </div>
          </div>
          <div className="design-head-actions">
            {review.designForTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(review.designForTaskId!)}>Feature ticket <I.IconArrowRight size={11} /></button> : null}
            {review.handoffProjectTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(review.handoffProjectTaskId!)}>Implementation ticket <I.IconArrowRight size={11} /></button> : null}
          </div>
        </div>
        <nav className="tabs-strip design-tabs" aria-label="Design view">
          <button role="tab" aria-selected={tab === "conversation"} data-active={tab === "conversation"} onClick={() => setTab("conversation")}>
            Conversation {active ? <span className="dot" /> : null}
          </button>
          <button role="tab" aria-selected={tab === "history"} data-active={tab === "history"} onClick={() => setTab("history")}>History</button>
          <span className="grow" />
          <span className="hint">Canvas pinned right</span>
        </nav>
      </header>

      {error || review.lastError ? <div className="banner design-studio-banner" role="alert">
        <span>{error ?? review.lastError}</span>
        {review.lastError && !active ? <button className="btn tiny" disabled={busy || designModelBlocked} onClick={() => void retryDiscovery()}>Try again with this model</button> : null}
      </div> : null}

      {tab === "history" ? <div className="design-history" aria-label="Design history">
        <p className="hint">Every reviewed output stays here. A new direction set replaces the options in the canvas; it never rewrites this history.</p>
        <div className="design-history-list">
          {[...review.versions].reverse().map(version => <button key={version.id} className="design-history-row"
            aria-pressed={version.id === shownDirections?.id}
            onClick={() => {
              if (version.stage === "directions") { setEarlierSetId(version.id); setCanvasTab("options"); }
              else if (version.stage === "spec") setCanvasTab("spec");
              else setCanvasTab("brief");
            }}>
            <span className="design-history-stage">{DESIGN_STAGE_LABELS[version.stage]}</span>
            <span className="design-history-main">
              <strong>v{version.version} · {version.artifact.title}</strong>
              <span>{relativeTime(version.createdAt)} · {version.status}{version.harness ? ` · ${version.harness}` : ""}</span>
            </span>
            <I.IconChevronRight size={11} />
          </button>)}
          {!review.versions.length ? <p className="empty-note">No stage has run yet. Start discovery from the Conversation tab.</p> : null}
        </div>
        {review.gates.length ? <section className="design-history-gates">
          <span className="section-title">Gate decisions</span>
          {review.gates.map(decision => <div key={decision.id} className="design-history-gate">
            <strong>{decision.gate.toUpperCase()} {decision.decision}</strong>
            <span>{relativeTime(decision.createdAt)}</span>
            {decision.directionId ? <span className="tag">{decision.directionId}</span> : null}
            {decision.note ? <p>{decision.note}</p> : null}
          </div>)}
        </section> : null}
      </div> : <div className="design-transcript" ref={scrollRef} aria-label="Design conversation">
        {!conversation.length && !active ? <div className="design-welcome">
          <I.IconSparkles size={24} />
          <h2>Start with the problem, not the pixels.</h2>
          <p>The design agent will work out the brief, challenge its own assumptions and come back with four visual designs. Answer its questions here whenever something is unclear.</p>
          <button className="btn primary" disabled={busy || designModelBlocked} onClick={() => void startDiscovery()}><I.IconPlay size={12} /> Start discovery</button>
        </div> : null}
        {conversation.map(entry => <ConversationEntry key={entry.id} entry={entry} onOpenCanvas={() => setCanvasTab("options")} />)}
        {active ? <div className="planning-agent-message design-agent-message" role="status">
          <span className="planning-message-label">DESIGN AGENT · {DESIGN_STAGE_LABELS[active.stage].toUpperCase()}</span>
          <div className="design-agent-text">{active.status === "queued" ? "Waiting for a design runtime…" : active.progress || "Working on the next output…"}</div>
          <span className="design-typing" aria-hidden="true"><i /><i /><i /></span>
        </div> : null}
        {pendingGate === "g1" && !active ? <div className="design-next-action">
          <p>The brief is ready. Continue to the critique and the four designs when you are happy with it.</p>
          <button className="btn primary" disabled={busy || designModelBlocked} onClick={() => void startDiscovery()}>Approve brief &amp; continue</button>
        </div> : null}
        {pendingGate === "g2" && !active ? <div className="design-next-action">
          <p>The four designs are ready in the canvas. Pick one to pin the spec, or describe what should change to redraw the set.</p>
          <button className="btn" onClick={() => setCanvasTab("options")}>Open the options</button>
        </div> : null}
        {pendingGate === "g3" && latestSpec && !active ? <div className="design-next-action">
          <p>This design is ready to hand off with the pinned spec v{latestSpec.version}.</p>
          <button className="btn primary" disabled={busy} onClick={() => void runAction("design.gate.decide", {
            reviewId, gate: "g3", decision: "approved", versionId: latestSpec.id, note: feedback || "Approved in the workspace.",
          })}>Approve & hand off <I.IconArrowRight size={11} /></button>
        </div> : null}
      </div>}

      <form className="design-composer" onSubmit={event => { event.preventDefault(); void sendMessage(); }}>
        <textarea ref={composerRef} aria-label="Message the design agent" rows={2} value={feedback}
          disabled={locked} placeholder={handedOff ? "This design is handed off. Start a new design to keep iterating."
            : pendingGate === "g2" ? "Want different options? Describe what should change and the agent will redraw all four."
              : "Reply to the design agent — answer a question, add context or ask for another pass…"}
          onChange={event => setFeedback(event.target.value)}
          onKeyDown={event => {
            if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) { event.preventDefault(); void sendMessage(); }
          }} />
        <div className="design-composer-actions">
          <DesignAgentChoice state={store.state} projectId={review.projectId} mode={review.mode} compact />
          <span className="grow" />
          <span className="hint">{active ? `${active.status === "queued" ? "Queued" : "Working"} · ${DESIGN_STAGE_LABELS[active.stage]}` : pendingGate === "g2" ? "Feedback replaces the four options" : "⌘↵ to send"}</span>
          {!review.versions.length ? <button type="button" className="btn" disabled={busy || designModelBlocked} onClick={() => void startDiscovery()}><I.IconPlay size={12} /> Start discovery</button> : null}
          <button className="btn primary" disabled={locked || designModelBlocked || !feedback.trim()} onClick={() => void sendMessage()}><I.IconArrowRight size={12} /> {pendingGate === "g2" ? "Send & redraw" : "Send"}</button>
        </div>
      </form>
    </section>

    <PaneResizer label="Resize design canvas" controls="design-canvas"
      value={Math.max(0, roomWidth - safeCanvasWidth - 7)}
      min={Math.max(320, roomWidth - CANVAS_MAX)}
      max={Math.max(320, roomWidth - CANVAS_MIN)}
      defaultValue={Math.max(320, roomWidth - CANVAS_DEFAULT)}
      onChange={value => setCanvas(roomWidth - value - 7)} />

    <aside className="design-canvas" id="design-canvas" aria-label="Design canvas">
      <header className="design-canvas-head">
        <div className="design-canvas-title">
          <strong>Design canvas</strong>
          <span>{shownDirections ? `Set v${shownDirections.version}` : spec ? `Spec v${spec.version}` : "No designs"} · {designCount || (spec ? 1 : 0)} option{(designCount || (spec ? 1 : 0)) === 1 ? "" : "s"}</span>
          <span className="design-canvas-live"><i />live</span>
          {grounding ? <span className={`tag ${grounding.provisional ? "amber" : "green"}`}>
            {grounding.provisional ? "Provisional" : "Grounded"}{grounding.provenance ? ` · ${grounding.provenance.shortCommit}` : ""}
          </span> : <span className="tag amber">No grounding</span>}
        </div>
        <nav className="tabs-strip design-canvas-tabs" aria-label="Canvas view">
          <button role="tab" aria-selected={canvasTab === "options"} data-active={canvasTab === "options"} onClick={() => setCanvasTab("options")}>Options</button>
          <button role="tab" aria-selected={canvasTab === "brief"} data-active={canvasTab === "brief"} onClick={() => setCanvasTab("brief")}>Brief</button>
          <button role="tab" aria-selected={canvasTab === "current"} data-active={canvasTab === "current"} onClick={() => setCanvasTab("current")}>Current state</button>
          <button role="tab" aria-selected={canvasTab === "spec"} data-active={canvasTab === "spec"} onClick={() => setCanvasTab("spec")}>Spec</button>
        </nav>
      </header>

      <div className="design-canvas-body">
        {!grounding || grounding.provisional ? <div className="design-grounding-warning" role="status">
          <I.IconAlert size={12} />
          <span>
            {grounding
              ? `Grounding is provisional — ${grounding.missing.length} current-product item${grounding.missing.length === 1 ? "" : "s"} missing.`
              : "This pass has no current-product grounding. The proposal is provisional."}
          </span>
          <button className="btn tiny" onClick={() => setCanvasTab("current")}>Review current state</button>
        </div> : null}
        {handedOff ? <div className="design-handoff-banner">
          <I.IconCheck size={14} />
          <div><strong>Handed off.</strong> {review.pinnedSpec ? `Pinned ${review.pinnedSpec.artifact.title} (v${review.pinnedSpec.version}).` : "The chosen design is pinned to the implementation ticket."} The design ticket is done; engineering starts separately.</div>
          {review.handoffProjectTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(review.handoffProjectTaskId!)}>Open ticket</button> : null}
        </div> : null}

        {canvasTab === "current" ? <DesignGroundingPanel grounding={grounding} currentState={currentState} />
          : canvasTab === "brief" ? <div className="design-canvas-doc">
          <Markdown text={review.brief} />
        </div> : canvasTab === "spec" ? (spec ? <div className="design-canvas-doc">
          <div className="design-canvas-doc-head">
            <div><strong>{spec.artifact.title}</strong>
              <span>v{spec.version} · {spec.status}{spec.approvedAt ? ` · ${relativeTime(spec.approvedAt)}` : ""}</span>
            </div>
            <button type="button" className="btn tiny" aria-label={`Open ${spec.artifact.title} full screen`} onClick={() => openVersion(spec)}>
              <I.IconExpand size={11} /> Full screen
            </button>
          </div>
          {spec.artifact.format === "html"
            ? <div className="design-canvas-preview-wrap">
              <iframe referrerPolicy="no-referrer" className="design-spec-preview" title={`${spec.artifact.title} preview`} sandbox="allow-scripts" srcDoc={designPreviewDocument(spec.artifact.body)} />
              <button type="button" className="design-proposal-open" aria-label={`Open ${spec.artifact.title} full screen`} title="Open full screen" onClick={() => openVersion(spec)}>
                <I.IconExpand size={11} /> Full screen
              </button>
            </div>
            : <Markdown text={spec.artifact.body} />}
          {spec.artifact.annotations?.length ? <div className="design-annotations"><span className="section-title">Annotations</span><ul>
            {spec.artifact.annotations.map(annotation => <li key={annotation.id}><strong>{annotation.id} · {annotation.target}</strong><span>{annotation.note}</span></li>)}
          </ul></div> : null}
        </div> : <div className="design-canvas-empty">
          <I.IconImage size={24} />
          <h2>No spec yet</h2>
          <p>Choosing an option pins its spec here. The canvas keeps the brief and the options one click away while you talk it through.</p>
        </div>) : shownDirections ? <>
          <p className="design-canvas-note"><I.IconSparkles size={11} /> Four materially different directions. Choose one, or ask the agent for a fresh set.</p>
          <div className="design-canvas-grid">
            {options.map((option, index) => <CanvasOption key={option.id} option={option} index={index}
              chosen={chosenId === option.id} canPick={canPick} handedOff={handedOff} busy={busy}
              onPick={() => void pick(option)} onReference={() => referenceInChat(option)} onExpand={() => openOption(option)} />)}
          </div>
          {options.length < 4 ? <p className="hint design-canvas-note-text">This set has {options.length} option{options.length === 1 ? "" : "s"}; the default workflow asks the agent for four. Sending feedback regenerates a full set.</p> : null}
          {directionVersions.length > 1 ? <section className="design-earlier-sets">
            <div className="design-earlier-head"><span>Earlier sets</span><span className="count">{directionVersions.length}</span><span className="grow" />
              {showEarlier ? <button className="btn tiny" onClick={() => setEarlierSetId("")}>Back to latest</button> : null}
            </div>
            {[...directionVersions].reverse().map(version => <button key={version.id} className="design-set-row" aria-pressed={version.id === shownDirections.id}
              onClick={() => setEarlierSetId(version.id)}>
              <span className="design-set-version">Set v{version.version}</span>
              <span className="design-set-names">{(version.artifact.options ?? version.artifact.directions ?? []).map(item => item.name).join(" · ")}</span>
              <span className={`tag ${version.status === "approved" ? "green" : "muted"}`}>{version.id === latestDirections?.id ? "latest" : "superseded"}</span>
            </button>)}
            <p className="design-canvas-note-text">Each set is pinned to the brief version it followed. Feedback replaces the four options; it never edits them.</p>
          </section> : null}
          <section className="design-whatnext">
            <span className="sets-label">If you choose</span>
            <ol>
              <li><b>G2</b> records the option against this set</li>
              <li>The spec compiles from the chosen HTML and pins</li>
              <li>The feature ticket gets the spec — no worker starts</li>
            </ol>
          </section>
        </> : spec ? <div className="design-canvas-doc">
          <div className="design-canvas-doc-head">
            <div><strong>{spec.artifact.title}</strong><span>v{spec.version} · {spec.status}</span></div>
            <button type="button" className="btn tiny" aria-label={`Open ${spec.artifact.title} full screen`} onClick={() => openVersion(spec)}>
              <I.IconExpand size={11} /> Full screen
            </button>
          </div>
          {spec.artifact.format === "html" ? <div className="design-canvas-preview-wrap">
            <iframe referrerPolicy="no-referrer" className="design-spec-preview" title={`${spec.artifact.title} preview`} sandbox="allow-scripts" srcDoc={designPreviewDocument(spec.artifact.body)} />
            <button type="button" className="design-proposal-open" aria-label={`Open ${spec.artifact.title} preview full screen`} title="Open full screen" onClick={() => openVersion(spec)}>
              <I.IconExpand size={11} /> Full screen
            </button>
          </div> : <Markdown text={spec.artifact.body} />}
        </div> : <div className="design-canvas-empty">
          <I.IconImage size={24} />
          <h2>{active ? "The agent is drawing the options" : "No designs yet"}</h2>
          <p>{active ? "Four visual directions will appear here when the agent finishes. You can keep talking in Conversation meanwhile." : "Start discovery and the agent will work out the brief, challenge it and come back with four visual designs."}</p>
          {!active ? <button className="btn primary" disabled={busy || designModelBlocked} onClick={() => void startDiscovery()}><I.IconPlay size={12} /> Start discovery</button> : null}
        </div>}
      </div>

      <footer className="design-canvas-foot">
        <span>{handedOff ? "Spec pinned · engineering starts separately" : "Picking pins the spec · no worker starts"}</span>
        <button className="btn tiny" disabled={!options.length} onClick={() => setGalleryOpen(true)}>Open gallery</button>
      </footer>
    </aside>

    {galleryOpen ? <div className="design-gallery-overlay" role="dialog" aria-modal="true" aria-label="Design gallery">
      <header className="design-gallery-overlay-head">
        <div>
          <strong>Design options</strong>
          <span className="hint">{showEarlier ? "Earlier set — reference it in chat or return to the latest options." : "Four visual directions. Pick one to pin the spec."}</span>
        </div>
        <span className="grow" />
        {directionVersions.length > 1 ? <select aria-label="Design set version" value={shownDirections?.id ?? ""} onChange={event => setEarlierSetId(event.target.value === latestDirections?.id ? "" : event.target.value)}>
          {[...directionVersions].reverse().map(version => <option key={version.id} value={version.id}>v{version.version} · {version.status}{version.id === latestDirections?.id ? " · latest" : ""}</option>)}
        </select> : null}
        <button className="icon-btn" aria-label="Close gallery" onClick={() => setGalleryOpen(false)}>×</button>
      </header>
      <div className="design-gallery-overlay-body">
        <div className="design-option-grid" data-count={Math.max(options.length, 1)}>
          {options.map((option, index) => <DesignOptionCard key={option.id} option={option} index={index}
            chosen={chosenId === option.id} canPick={canPick} handedOff={handedOff} busy={busy}
            onPick={() => void pick(option)} onReference={() => referenceInChat(option)} onExpand={() => openOption(option)} />)}
        </div>
        {shownDirections ? <div className="design-gallery-meta">Set v{shownDirections.version} · {relativeTime(shownDirections.createdAt)} · {shownDirections.harness || "built-in"}</div> : null}
      </div>
    </div> : null}

    {expandedProposal ? <DesignProposalViewer proposal={expandedProposal} onClose={() => setExpandedProposal(null)} /> : null}
  </div>;
}
