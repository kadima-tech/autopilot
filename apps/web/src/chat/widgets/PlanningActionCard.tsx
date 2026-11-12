import type { PlanningAction } from "@autopilot/contracts";
import { Markdown } from "../../components/Markdown";
import { PLANNING_STATUS_LABELS as statusLabels } from "../../lib/planning";
import { DesignDecisionBadge } from "./DesignDecisionBadge";
import type { WidgetCtx } from "./registry";

export interface PlanningActionCardData {
  action: PlanningAction;
  /** Resolves the title of actions that only name a task id. */
  tasks?: { id: string; title: string }[];
  focused?: boolean;
}

/** One proposed board change; `decide(action.id, "apply" | "dismiss")`. */
export function PlanningActionCard({ data, ctx }: { data: PlanningActionCardData; ctx: WidgetCtx }) {
  const { action, tasks = [], focused = false } = data;
  const busy = ctx.busy;
  const onDecision = (decision: "apply" | "dismiss") => ctx.decide(action.id, decision);
  return <article data-action-id={action.id} data-focused={focused}><div className="row"><span className="tag">{action.action.kind.replaceAll("_"," ")}</span><span className="grow"/><span className="hint">{action.status}</span></div><strong>{"title" in action.action&&action.action.title?action.action.title:"taskId" in action.action?tasks.find(t=>t.id===(action.action as {taskId:string}).taskId)?.title??action.action.taskId:"Project change"}</strong><p>{action.reason}</p>{action.actor?<p className="hint">Requested by {action.actor.name} · external MCP client</p>:null}<DesignDecisionBadge action={action.action}/>{"objective" in action.action&&action.action.objective?<details><summary>Objective</summary><Markdown text={action.action.objective}/></details>:null}{"outcome" in action.action&&action.action.outcome?<><p>{action.action.outcome}</p><details><summary>Boundaries and acceptance criteria</summary><p><strong>Boundaries</strong></p><p>{action.action.boundaries}</p><p><strong>Acceptance criteria</strong></p><p>{action.action.acceptanceCriteria}</p></details></>:null}{"status" in action.action&&action.action.status&&action.action.kind!=="refine_note"?<p className="hint">Move to {statusLabels[action.action.status]}</p>:null}{action.action.kind==="refine_note"?<p className="hint">Pending only: no ticket exists until you approve this proposal.</p>:null}{action.action.kind==="update_task"&&action.action.status==="in_progress"?<p className="hint">This board update does not start a worker.</p>:null}{action.status==="pending"?<div className="row"><button className="btn tiny primary" disabled={busy} onClick={()=>onDecision("apply")}>{action.action.kind==="delegate"?"Approve worker start":action.action.kind==="refine_note"?(action.action.intent==="update"?"Update ticket":"Create ticket"):"Apply change"}</button><button className="btn tiny" disabled={busy} onClick={()=>onDecision("dismiss")}>Dismiss</button></div>:null}{action.result?.error&&<p className="error-text">{String(action.result.error)}</p>}</article>;
}
