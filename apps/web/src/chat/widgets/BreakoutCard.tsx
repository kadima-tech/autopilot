import type { PlanningBreakout } from "@autopilot/contracts";
import type { WidgetCtx } from "./registry";

/**
 * The card is a link back to the same project, not a second surface: opening it
 * selects the breakout conversation in this workspace, and the parent PM thread
 * stays one click away.
 */
export function BreakoutCard({ data, ctx }: { data: { breakout: PlanningBreakout }; ctx: WidgetCtx }) {
  const { breakout } = data;
  const returned=breakout.status==="returned";
  return <article className="planning-breakout-card" data-breakout-status={breakout.status} data-breakout-id={breakout.id}>
    <div className="row"><span className="pill breakout">Breakout</span><strong>{breakout.title}</strong><span className={`pill breakout-${breakout.status}`}>{returned?"Returned to PM":"Open"}</span><span className="grow"/><button type="button" className="btn tiny" disabled={ctx.busy} onClick={()=>ctx.open({kind:"conversation",id:breakout.conversationId})}>Open breakout</button></div>
    <p className="planning-breakout-card-problem">{breakout.problem}</p>
    {returned?<div className="planning-breakout-card-summary"><strong>Returned findings</strong>{breakout.summary?<p>{breakout.summary}</p>:null}<span className="hint">{breakout.noteIds.length} {breakout.noteIds.length===1?"note":"notes"} · {breakout.actionIds.length} ticket {breakout.actionIds.length===1?"proposal":"proposals"} returned. Nothing was created or started by returning.</span></div>:<span className="hint">Focused conversation still open. Findings have not returned to this PM thread yet.</span>}
    <span className="hint">Linked from {breakout.parentConversationTitle||"the PM thread"}</span>
  </article>;
}
