import type { PlanningAction } from "@autopilot/contracts";

/**
 * The design decision a proposal carries. It is shown before approval so the
 * user decides on the ticket and its design pass in one gesture; older pending
 * proposals without a recorded decision simply render nothing.
 */
function designDecisionForAction(action: PlanningAction["action"]): { decision: "required" | "not_required"; reason: string } | null {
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
