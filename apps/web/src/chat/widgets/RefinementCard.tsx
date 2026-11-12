import { useEffect, useState } from "react";
import { PROJECT_NOTE_STATUS_LABELS, type NoteRefinementSession, type PlanningAction } from "@autopilot/contracts";
import * as I from "../../components/icons";
import { DesignDecisionBadge } from "./DesignDecisionBadge";
import type { WidgetCtx } from "./registry";

export interface RefinementCardData {
  session: NoteRefinementSession;
  /** The session's proposals' full actions, for their outcome and criteria. */
  actions?: PlanningAction[];
}

/**
 * One refinement session in the conversation: its note scope, per-note state
 * and the one-ticket proposals grouped by note. The session is server-backed,
 * so this is the same card after a reload.
 *
 * No proposal is created or applied by rendering this card. Approval and
 * rejection call the same bulk decision path for one or many proposals
 * (`decide(session.id, "apply" | "dismiss", actionIds?)`); no ticket is
 * created until the user explicitly clicks or asks the PM in chat.
 */
export function RefinementCard({ data, ctx }: { data: RefinementCardData; ctx: WidgetCtx }) {
  const { session, actions = [] } = data;
  const busy = ctx.busy;
  const pending=session.notes.flatMap(note=>note.proposals.filter(proposal=>proposal.status==="pending"));
  const signature=pending.map(proposal=>proposal.actionId).join(",");
  const [selected,setSelected]=useState<Set<string>>(new Set());
  useEffect(()=>{setSelected(new Set(signature?signature.split(","):[]));},[signature]);
  const actionFor=(actionId:string)=>actions.find(action=>action.id===actionId);
  const toggle=(actionId:string)=>setSelected(current=>{
    const next=new Set(current);
    if(next.has(actionId))next.delete(actionId);else next.add(actionId);
    return next;
  });
  const selectedIds=pending.map(proposal=>proposal.actionId).filter(id=>selected.has(id));
  const decide=(decision:"apply"|"dismiss",ids?:string[])=>ctx.decide(session.id,decision,ids);
  const openTask=(taskId:string)=>ctx.open({kind:"task",id:taskId});
  return <section className="refinement-session" aria-label="Note refinement session" data-session-id={session.id}>
    <header className="refinement-session-head">
      <div className="row"><strong>Refinement session</strong><span className={`pill refinement-${session.status}`}>{session.status==="completed"?"Completed":"In refinement"}</span><span className="grow"/><span className="hint">{session.notes.length} {session.notes.length===1?"note":"notes"}</span></div>
      <p className="hint">One proposal per high-level ticket. Nothing is created until you approve it.</p>
    </header>
    <div className="refinement-notes">
      {session.notes.map(note=><article key={note.noteId} className="refinement-note" data-note-state={note.state}>
        <div className="row">
          <strong>{note.title||"Untitled note"}</strong>
          <span className={`pill note-${note.noteStatus}`}>{PROJECT_NOTE_STATUS_LABELS[note.noteStatus]??note.noteStatus}</span>
          <span className={`pill refinement-state-${note.state}`}>{note.state}</span>
        </div>
        {note.state==="dismissed"?<p className="hint">Dismissed from this session: {note.reason||"no reason recorded"}. No ticket was created; the note is recoverable in Notes.</p>:null}
        {note.producedTickets.length>0?<div className="refinement-ticket-links"><span className="hint">Produced tickets:</span>{note.producedTickets.map(ticket=><button key={ticket.id} className="btn tiny" onClick={()=>openTask(ticket.id)}>{ticket.title} <I.IconArrowRight size={11}/></button>)}</div>:null}
        {note.proposals.length?<div className="refinement-proposals">{note.proposals.map(proposal=>{
          const action=actionFor(proposal.actionId);
          const refinement=action?.action.kind==="refine_note"?action.action:null;
          return <article key={proposal.actionId} className="refinement-proposal" data-proposal-status={proposal.status}>
            <div className="row">
              {proposal.status==="pending"?<input type="checkbox" aria-label={`Select proposal ${proposal.title}`} checked={selected.has(proposal.actionId)} onChange={()=>toggle(proposal.actionId)}/>:null}
              <strong>{proposal.title}</strong>
              <span className="tag">{proposal.intent==="update"?"Update linked ticket":"New ticket"}</span>
              <span className="grow"/>
              <span className="hint">{proposal.status}</span>
            </div>
            {refinement?<>
              <p>{refinement.outcome}</p>
              <DesignDecisionBadge action={refinement}/>
              <details><summary>Boundaries and acceptance criteria</summary><p><strong>Boundaries</strong></p><p>{refinement.boundaries}</p><p><strong>Acceptance criteria</strong></p><p>{refinement.acceptanceCriteria}</p></details>
            </>:null}
            {proposal.status==="pending"?<div className="row"><button className="btn tiny primary" disabled={busy} onClick={()=>decide("apply",[proposal.actionId])}>Approve proposal</button><button className="btn tiny" disabled={busy} onClick={()=>decide("dismiss",[proposal.actionId])}>Reject</button></div>:null}
            {proposal.taskId?<button className="btn tiny" onClick={()=>openTask(proposal.taskId!)}>Open ticket <I.IconArrowRight size={11}/></button>:null}
          </article>;
        })}</div>:<p className="hint">No proposal yet for this note.</p>}
      </article>)}
    </div>
    {pending.length?<footer className="refinement-session-foot">
      <span className="hint">{selectedIds.length} of {pending.length} selected</span>
      <span className="grow"/>
      <button className="btn tiny primary" disabled={busy||selectedIds.length===0} onClick={()=>decide("apply",selectedIds)}>Approve selected</button>
      <button className="btn tiny" disabled={busy||selectedIds.length===0} onClick={()=>decide("dismiss",selectedIds)}>Reject selected</button>
      <button className="btn tiny" disabled={busy} onClick={()=>decide("apply")}>Approve all</button>
      <button className="btn tiny" disabled={busy} onClick={()=>decide("dismiss")}>Reject all</button>
    </footer>:null}
  </section>;
}
