import { useEffect, useRef } from "react";
import type { PlanningAction } from "@autopilot/contracts";
import { Markdown } from "./Markdown";

export const statusLabels: Record<string,string> = { backlog:"Backlog",planned:"Planned",in_progress:"In Progress",in_review:"In Review",done:"Done",cancelled:"Cancelled" };

/**
 * The design decision a proposal carries. It is shown before approval so the
 * user decides on the ticket and its design pass in one gesture; older pending
 * proposals without a recorded decision simply render nothing.
 */
export function designDecisionForAction(action: PlanningAction["action"]): { decision: "required" | "not_required"; reason: string } | null {
  if (action.kind !== "create_task" && action.kind !== "update_task" && action.kind !== "refine_note") return null;
  if (!action.designDecision) return null;
  return { decision: action.designDecision, reason: action.designReason ?? "" };
}

export function DesignDecisionBadge({ action }: { action: PlanningAction["action"] }) {
  const decision = designDecisionForAction(action);
  if (!decision) return null;
  return <p className="design-decision" data-design-decision={decision.decision}>
    <strong>Design:</strong> {decision.decision === "required" ? "Required" : "Not required"} — {decision.reason}
  </p>;
}

/**
 * Approval cards shared by the PM thread and a breakout.
 *
 * A breakout's new-ticket proposal uses the same ledger and the same explicit
 * approval path as the PM. The card never applies anything by rendering; the
 * only mutation is the user's button press.
 */
export function ActionList({actions,selectedId,busy,onDecision,tasks=[]}:{actions:PlanningAction[];tasks?:{id:string;title:string}[];selectedId?:string;busy:boolean;onDecision:(action:PlanningAction,decision:"apply"|"dismiss")=>unknown}) {
  const ref=useRef<HTMLDivElement>(null);
  useEffect(()=>{if(selectedId)ref.current?.querySelector<HTMLElement>(`[data-action-id="${CSS.escape(selectedId)}"]`)?.scrollIntoView({block:"nearest"});},[selectedId]);
  return <div className="planning-actions" ref={ref}>{!actions.length?<p className="hint">No proposed changes yet. Ask your project manager to prepare a plan.</p>:actions.map(action=><article key={action.id} data-action-id={action.id} data-focused={action.id===selectedId}><div className="row"><span className="tag">{action.action.kind.replaceAll("_"," ")}</span><span className="grow"/><span className="hint">{action.status}</span></div><strong>{"title" in action.action&&action.action.title?action.action.title:"taskId" in action.action?tasks.find(t=>t.id===(action.action as {taskId:string}).taskId)?.title??action.action.taskId:"Project change"}</strong><p>{action.reason}</p>{action.actor?<p className="hint">Requested by {action.actor.name} · external MCP client</p>:null}<DesignDecisionBadge action={action.action}/>{"objective" in action.action&&action.action.objective?<details><summary>Objective</summary><Markdown text={action.action.objective}/></details>:null}{"outcome" in action.action&&action.action.outcome?<><p>{action.action.outcome}</p><details><summary>Boundaries and acceptance criteria</summary><p><strong>Boundaries</strong></p><p>{action.action.boundaries}</p><p><strong>Acceptance criteria</strong></p><p>{action.action.acceptanceCriteria}</p></details></>:null}{"status" in action.action&&action.action.status&&action.action.kind!=="refine_note"?<p className="hint">Move to {statusLabels[action.action.status]}</p>:null}{action.action.kind==="refine_note"?<p className="hint">Pending only: no ticket exists until you approve this proposal.</p>:null}{action.action.kind==="update_task"&&action.action.status==="in_progress"?<p className="hint">This board update does not start a worker.</p>:null}{action.status==="pending"?<div className="row"><button className="btn tiny primary" disabled={busy} onClick={()=>onDecision(action,"apply")}>{action.action.kind==="delegate"?"Approve worker start":action.action.kind==="refine_note"?(action.action.intent==="update"?"Update ticket":"Create ticket"):action.action.kind==="create_task"?"Create ticket":"Apply change"}</button><button className="btn tiny" disabled={busy} onClick={()=>onDecision(action,"dismiss")}>Dismiss</button></div>:null}{action.result?.error&&<p className="error-text">{String(action.result.error)}</p>}</article>)}</div>;
}
