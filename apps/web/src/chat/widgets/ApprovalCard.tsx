import * as I from "../../components/icons";
import type { WidgetCtx } from "./registry";

export interface ApprovalCardData {
  approvalId?: string | null;
  title: string;
  detail?: string | null;
}

/** The pending approval a run is waiting on; `decide` receives "approved" or "denied". */
export function ApprovalCard({ data, ctx }: { data: ApprovalCardData; ctx: WidgetCtx }) {
  return (
    <div className="banner">
      <I.IconShield size={15} />
      <span style={{ flex: 1 }}>
        <strong>Approval required.</strong> {data.detail || data.title}
      </span>
      <button className="btn tiny primary" onClick={() => void ctx.decide(data.approvalId!, "approved")}>
        Approve
      </button>
      <button className="btn tiny danger" onClick={() => void ctx.decide(data.approvalId!, "denied")}>
        Deny
      </button>
    </div>
  );
}
