import { useCallback, useEffect, useRef, useState } from "react";
import type { BreakoutNote, BreakoutSummary, PlanningAction, PlanningDetail } from "@autopilot/contracts";
import { BREAKOUT_STATUS_LABELS } from "@autopilot/contracts";
import { relativeTime } from "../lib/api";
import { planningRequest } from "../lib/planning";
import { store, type UiState } from "../lib/store";
import { Markdown } from "./Markdown";
import { ActionList } from "./PlanningActions";
import * as I from "./icons";

const conversationBase = (id: string) => `/api/planning/conversations/${encodeURIComponent(id)}`;

/**
 * The breakouts opened from one PM conversation, shown above its transcript.
 *
 * Every breakout stays linked and findable: this strip is the link inside the
 * PM thread, and the project-level list makes older ones reachable later.
 */
export function BreakoutLinkStrip({ breakouts, onOpen }: { breakouts: BreakoutSummary[]; onOpen: (id: string) => void }) {
  if (!breakouts.length) return null;
  return <section className="breakout-strip" aria-label="Breakouts from this PM conversation">
    <div className="row"><I.IconChat size={12}/><strong>Breakouts from this conversation</strong><span className="count">{breakouts.length}</span><span className="grow"/></div>
    <div className="breakout-strip-links">
      {breakouts.map(breakout => <button key={breakout.id} className="breakout-link" data-status={breakout.status} onClick={() => onOpen(breakout.id)}>
        <span className="breakout-link-title">{breakout.title}</span>
        <span className={`pill breakout-${breakout.status}`}>{BREAKOUT_STATUS_LABELS[breakout.status]}</span>
        <time className="hint">{relativeTime(breakout.updatedAt)}</time>
        <I.IconChevronRight size={11}/>
      </button>)}
    </div>
  </section>;
}

/** Findability after the PM thread has moved on: every breakout in the project. */
export function BreakoutProjectList({ breakouts, onOpen }: { breakouts: BreakoutSummary[]; onOpen: (id: string) => void }) {
  if (!breakouts.length) return <div className="planning-activity"><p className="hint">No breakouts yet. Open one from a PM conversation when one problem needs focused work away from the main thread.</p></div>;
  return <div className="breakout-project-list" aria-label="Project breakouts">
    {breakouts.map(breakout => <article key={breakout.id} className="breakout-project-row" data-status={breakout.status}>
      <div className="row">
        <strong>{breakout.title}</strong>
        <span className={`pill breakout-${breakout.status}`}>{BREAKOUT_STATUS_LABELS[breakout.status]}</span>
        <span className="grow"/>
        <time className="hint">Updated {relativeTime(breakout.updatedAt)}</time>
        <button className="btn tiny" onClick={() => onOpen(breakout.id)}>Open breakout <I.IconChevronRight size={11}/></button>
      </div>
      <p className="hint">From {breakout.parentTitle ?? "a PM conversation"} · opened {relativeTime(breakout.createdAt)}</p>
      <p>{breakout.problem}</p>
    </article>)}
  </div>;
}

/** The compact entry dialog: one described problem, nothing else. */
export function BreakoutDialog({ busy, error, onClose, onSubmit }: { busy: boolean; error: string | null; onClose: () => void; onSubmit: (input: { title: string; problem: string }) => unknown }) {
  const [title, setTitle] = useState("");
  const [problem, setProblem] = useState("");
  return <div className="overlay" onKeyDown={event => { if (event.key === "Escape") onClose(); }}>
    <form className="modal breakout-modal" role="dialog" aria-modal="true" aria-label="Open a breakout" onSubmit={event => { event.preventDefault(); if (problem.trim()) void onSubmit({ title: title.trim(), problem: problem.trim() }); }}>
      <div className="modal-head">Open a breakout<button type="button" className="icon-btn" aria-label="Close breakout dialog" onClick={onClose}>×</button></div>
      <div className="modal-body">
        <p className="hint">A breakout is a focused conversation for one problem. It is linked from this PM thread and cannot see or change it; it can read the project, file notes and propose tickets. No ticket is created and no worker starts until you approve it.</p>
        <label htmlFor="breakout-title">Title <span className="hint">(optional)</span></label>
        <input id="breakout-title" value={title} maxLength={160} onChange={event => setTitle(event.target.value)} placeholder="e.g. Compare the import approaches"/>
        <label htmlFor="breakout-problem">Problem to work through</label>
        <textarea id="breakout-problem" autoFocus value={problem} maxLength={8000} onChange={event => setProblem(event.target.value)} placeholder="Describe the one problem, the questions to settle and what a useful outcome looks like."/>
        {error ? <p className="error-text" role="alert">{error}</p> : null}
        <div className="row"><span className="grow"/><button type="button" className="btn" onClick={onClose}>Cancel</button><button className="btn primary" disabled={busy || !problem.trim()}>{busy ? "Opening…" : "Open breakout"}</button></div>
      </div>
    </form>
  </div>;
}

/**
 * The return dialog is the explicit gesture that sends findings to the PM.
 *
 * The summary, notes and pending proposals are all editable selections. The
 * dialog states plainly that returning creates nothing; selected proposals stay
 * pending for approval in the PM thread.
 */
export function BreakoutReturnDialog({ notes, proposals, defaultSummary, busy, error, onClose, onSubmit }: {
  notes: BreakoutNote[];
  proposals: PlanningAction[];
  defaultSummary: string;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onSubmit: (input: { summary: string; noteIds: string[]; actionIds: string[] }) => unknown;
}) {
  const [summary, setSummary] = useState(defaultSummary);
  const [noteIds, setNoteIds] = useState<Set<string>>(() => new Set(notes.map(note => note.id)));
  const [actionIds, setActionIds] = useState<Set<string>>(() => new Set(proposals.map(action => action.id)));
  const toggle = (set: Set<string>, setter: (next: Set<string>) => void, id: string) => {
    const next = new Set(set);
    if (next.has(id)) next.delete(id); else next.add(id);
    setter(next);
  };
  return <div className="overlay" onKeyDown={event => { if (event.key === "Escape") onClose(); }}>
    <form className="modal breakout-return-modal" role="dialog" aria-modal="true" aria-label="Return breakout findings to the PM thread" onSubmit={event => {
      event.preventDefault();
      if (summary.trim()) void onSubmit({ summary: summary.trim(), noteIds: [...noteIds], actionIds: [...actionIds] });
    }}>
      <div className="modal-head">Return findings to the PM thread<button type="button" className="icon-btn" aria-label="Close return dialog" onClick={onClose}>×</button></div>
      <div className="modal-body">
        <p className="hint">This sends a summary and the selected findings to the PM conversation. Returning creates no ticket and starts no worker. Selected ticket proposals stay pending until you approve them in the PM thread.</p>
        <label htmlFor="breakout-return-summary">Summary for the PM thread</label>
        <textarea id="breakout-return-summary" value={summary} maxLength={20000} onChange={event => setSummary(event.target.value)} placeholder="What did this breakout decide, find or recommend?"/>
        <fieldset className="breakout-return-picks">
          <legend>Findings notes <span className="hint">({noteIds.size} of {notes.length} selected)</span></legend>
          {notes.length ? notes.map(note => <label key={note.id} className="breakout-return-pick">
            <input type="checkbox" checked={noteIds.has(note.id)} onChange={() => toggle(noteIds, setNoteIds, note.id)}/>
            <span><strong>{note.title || "Untitled finding"}</strong><small>{note.excerpt}</small></span>
          </label>) : <p className="hint">This breakout filed no notes. The summary can still carry the outcome.</p>}
        </fieldset>
        <fieldset className="breakout-return-picks">
          <legend>Ticket proposals <span className="hint">({actionIds.size} of {proposals.length} selected, approval still required)</span></legend>
          {proposals.length ? proposals.map(action => <label key={action.id} className="breakout-return-pick">
            <input type="checkbox" checked={actionIds.has(action.id)} onChange={() => toggle(actionIds, setActionIds, action.id)}/>
            <span><strong>{"title" in action.action ? action.action.title : "Proposed ticket"}</strong><small>{action.reason}</small></span>
          </label>) : <p className="hint">No ticket proposals yet.</p>}
        </fieldset>
        {error ? <p className="error-text" role="alert">{error}</p> : null}
        <div className="row"><span className="grow"/><button type="button" className="btn" onClick={onClose}>Cancel</button><button className="btn primary" disabled={busy || !summary.trim()}>{busy ? "Returning…" : "Send to PM thread"}</button></div>
      </div>
    </form>
  </div>;
}

/** The PM thread's receipt for one returned breakout. */
export function BreakoutReturnCard({ payload, proposals, busy, onOpenBreakout, onOpenNote, onDecision }: {
  payload: Record<string, unknown>;
  proposals: PlanningAction[];
  busy: boolean;
  onOpenBreakout: (id: string) => void;
  onOpenNote: (id: string) => void;
  onDecision: (action: PlanningAction, decision: "apply" | "dismiss") => unknown;
}) {
  const noteTitles = Array.isArray(payload.noteTitles) ? payload.noteTitles as Array<{ id: string; title: string }> : [];
  return <section className="breakout-return-card" aria-label="Returned breakout findings">
    <div className="row">
      <span className="pill breakout-returned">Breakout returned</span>
      <strong>{String(payload.title ?? "Breakout findings")}</strong>
      <span className="grow"/>
      <button className="btn tiny" onClick={() => onOpenBreakout(String(payload.breakoutId ?? ""))}>Open breakout <I.IconChevronRight size={11}/></button>
    </div>
    <Markdown text={String(payload.summary ?? "")}/>
    {noteTitles.length ? <div className="breakout-note-links"><span className="hint">Findings notes:</span>{noteTitles.map(note => <button key={note.id} className="btn tiny" onClick={() => onOpenNote(note.id)}>{note.title || note.id}</button>)}</div> : null}
    {proposals.length ? <div className="breakout-return-proposals">
      <p className="hint">Ticket proposals from this breakout. Nothing has been created; each needs your explicit approval.</p>
      <ActionList actions={proposals} busy={busy} onDecision={onDecision}/>
    </div> : null}
  </section>;
}

/**
 * The breakout surface.
 *
 * It is its own conversation: transcript, composer and turn state come from the
 * same planning endpoints as the PM, but the agent's token is scoped to this
 * conversation and its smaller tool set. The backlinks keep both conversations
 * alive while the user moves between them.
 */
export function BreakoutWorkspace({ state, projectId, breakoutId, onBack, onOpenPm, onOpenNote }: {
  state: UiState;
  projectId: string;
  breakoutId: string;
  onBack: () => void;
  onOpenPm: (parentId: string) => void;
  onOpenNote: (noteId: string) => void;
}) {
  const [detail, setDetail] = useState<PlanningDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState("");
  const [returnOpen, setReturnOpen] = useState(false);
  const transcript = useRef<HTMLDivElement>(null);
  const active = detail?.turn ? ["queued", "running"].includes(detail.turn.status) : false;
  const returned = detail?.breakout?.status === "returned";
  const project = state.projects.find(item => item.id === projectId);

  const load = useCallback(async (signal?: AbortSignal) => {
    const data = await planningRequest<PlanningDetail>(conversationBase(breakoutId), "GET", undefined, signal);
    setDetail(data);
  }, [breakoutId]);
  useEffect(() => {
    const controller = new AbortController();
    void load(controller.signal).catch(err => { if (!controller.signal.aborted) setError(err instanceof Error ? err.message : String(err)); });
    return () => controller.abort();
  }, [load, state.planningVersion, state.connection]);
  useEffect(() => { if (!active) return; const timer = setInterval(() => void load().catch(() => {}), 4000); return () => clearInterval(timer); }, [active, load]);
  useEffect(() => { const node = transcript.current; if (node) node.scrollTop = node.scrollHeight; }, [detail?.events.length]);

  const send = async () => {
    if (busy || active || returned || !draft.trim()) return;
    setBusy(true); setError(null);
    try {
      await planningRequest(`${conversationBase(breakoutId)}/messages`, "POST", { text: draft, requestId: crypto.randomUUID() });
      setDraft("");
      await load();
    } catch (err) { setError(err instanceof Error ? err.message : String(err)); }
    finally { setBusy(false); }
  };
  const decide = async (action: PlanningAction, decision: "apply" | "dismiss") => {
    setBusy(true); setError(null);
    try {
      await planningRequest(`${conversationBase(action.conversationId)}/actions/${encodeURIComponent(action.id)}`, "POST", { decision });
      await load();
      await store.refreshProjectTasks();
      await store.refreshSnapshot();
    } catch (err) { setError(err instanceof Error ? err.message : String(err)); }
    finally { setBusy(false); }
  };
  const returnFindings = async (input: { summary: string; noteIds: string[]; actionIds: string[] }) => {
    setBusy(true); setError(null);
    try {
      await planningRequest(`${conversationBase(breakoutId)}/breakout/return`, "POST", input);
      setReturnOpen(false);
      await load();
    } catch (err) { setError(err instanceof Error ? err.message : String(err)); }
    finally { setBusy(false); }
  };

  const events = detail?.events.filter(event => ["user.message", "agent.message", "action.proposed", "notes.created", "breakout.returned"].includes(event.type)) ?? [];
  const notes = detail?.breakoutNotes ?? [];
  const pendingProposals = (detail?.actions ?? []).filter(action => action.status === "pending" && action.action.kind === "create_task");
  const latestAgent = [...(detail?.events ?? [])].reverse().find(event => event.type === "agent.message");
  const defaultSummary = detail?.breakout?.summary?.trim() || String(latestAgent?.payload.text ?? "").slice(0, 8000);

  return <div className="planning-room breakout-room">
    <section className="planning-conversation" aria-label="Breakout conversation">
      <header className="detail-head">
        <div className="detail-title-row">
          <div className="grow">
            <div className="detail-title">{detail?.breakout?.title ?? "Breakout"}</div>
            <div className="detail-sub">
              <span className={`pill breakout-${detail?.breakout?.status ?? "open"}`}>{BREAKOUT_STATUS_LABELS[detail?.breakout?.status ?? "open"]}</span>
              <span>{project?.name ?? "Project"}</span>
              {detail?.parent ? <button className="planning-policy" title="Back to the linked PM conversation" onClick={() => onOpenPm(detail.parent!.id)}>From PM: {detail.parent.title} <I.IconChevronRight size={11}/></button> : null}
            </div>
          </div>
          <div className="planning-chat-actions">
            <button className="btn tiny" onClick={onBack}>← PM thread</button>
            {returned ? <button className="btn tiny" onClick={() => detail?.parent && onOpenPm(detail.parent.id)}>Review in PM</button> : <button className="btn tiny primary" onClick={() => setReturnOpen(true)}>Return findings to PM</button>}
          </div>
        </div>
        {detail?.breakout?.problem ? <p className="breakout-problem"><strong>Problem:</strong> {detail.breakout.problem}</p> : null}
        <div className="breakout-findings-bar" role="status">
          <span><strong>{notes.length}</strong> finding {notes.length === 1 ? "note" : "notes"}</span>
          <span><strong>{pendingProposals.length}</strong> pending ticket {pendingProposals.length === 1 ? "proposal" : "proposals"}</span>
          <span className="hint">No ticket is created and no worker starts without your approval.</span>
        </div>
      </header>
      {error ? <div className="planning-error" role="alert">{error}<button className="icon-btn" aria-label="Dismiss error" onClick={() => setError(null)}>×</button></div> : null}
      <div className="planning-transcript" ref={transcript} aria-label="Breakout conversation messages">
        {!events.length ? <div className="planning-welcome"><h2>Work the problem</h2><p>This breakout has its own conversation and a smaller tool set: it can read the project, file finding notes and propose tickets. Nothing reaches the board until you return the findings and approve a proposal.</p></div> : null}
        {events.map(event => {
          if (event.type === "user.message") return <div className="planning-user-message" key={`event-${event.seq}`}><Markdown text={String(event.payload.text ?? "")}/></div>;
          if (event.type === "agent.message") return <div className="planning-agent-message" key={`event-${event.seq}`}><span className="planning-message-label">BREAKOUT AGENT</span><Markdown text={String(event.payload.text ?? "")}/></div>;
          if (event.type === "action.proposed") {
            const action = detail?.actions.find(item => item.id === event.payload.actionId);
            return action ? <ActionList key={`event-${event.seq}`} actions={[action]} busy={busy} onDecision={decide}/> : null;
          }
          if (event.type === "notes.created") {
            const created = Array.isArray(event.payload.created) ? event.payload.created as Array<{ noteId: string; title: string }> : [];
            return <div className="breakout-note-event" key={`event-${event.seq}`}><div className="row"><I.IconInbox size={12}/><strong>Filed {created.length} finding {created.length === 1 ? "note" : "notes"}</strong></div>{created.map(note => <button key={note.noteId} className="btn tiny" onClick={() => onOpenNote(note.noteId)}>{note.title || note.noteId}</button>)}</div>;
          }
          if (event.type === "breakout.returned") return <div className="breakout-return-event" key={`event-${event.seq}`}><div className="row"><span className="pill breakout-returned">Returned</span><strong>Findings sent to the PM thread</strong></div><Markdown text={String(event.payload.summary ?? "")}/></div>;
          return null;
        })}
        {active ? <div className="planning-progress" role="status"><span className="dot"/>{detail?.turn?.status === "queued" ? "Waiting for runtime capacity…" : "Breakout agent is working…"}</div> : null}
        {detail?.turn?.error ? <div className="planning-error" role="status">{detail.turn.error}</div> : null}
      </div>
      {returned
        ? <div className="planning-composer"><span className="hint">This breakout has returned its findings. It is read-only now; review the notes and proposals in the PM thread or open a new breakout for another problem.</span><button className="btn tiny" onClick={onBack}>Back to PM thread</button></div>
        : <form className="planning-composer" onSubmit={event => { event.preventDefault(); void send(); }}>
            <textarea aria-label="Message the breakout agent" placeholder="Message the breakout agent…" value={draft} onChange={event => setDraft(event.target.value)} disabled={busy || active} onKeyDown={event => {
              if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); void send(); }
            }}/>
            <div>
              <span className="hint">Scoped to this breakout · notes and ticket proposals only</span>
              <span className="grow"/>
              <button className="btn tiny" type="button" onClick={() => setReturnOpen(true)}>Review and return</button>
              <button className="btn tiny primary" disabled={busy || active || !draft.trim()}>{active ? "Working…" : "Send"}</button>
            </div>
          </form>}
    </section>
    {returnOpen ? <BreakoutReturnDialog notes={notes} proposals={pendingProposals} defaultSummary={defaultSummary} busy={busy} error={error} onClose={() => setReturnOpen(false)} onSubmit={returnFindings}/> : null}
  </div>;
}
