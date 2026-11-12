import { DESIGN_STAGE_LABELS, type DesignStage } from "@autopilot/contracts";
import { Markdown } from "../../components/Markdown";
import * as I from "../../components/icons";
import type { WidgetCtx } from "./registry";

export interface DesignAgentMessageData {
  body: string;
  stage: DesignStage | null;
  question?: boolean;
}

/** A design agent turn; a directions stage offers `open({ kind: "design.canvas" })`. */
export function DesignAgentMessage({ data, ctx }: { data: DesignAgentMessageData; ctx: WidgetCtx }) {
  return <div className="planning-agent-message design-agent-message">
    <span className="planning-message-label">DESIGN AGENT{data.stage ? ` · ${DESIGN_STAGE_LABELS[data.stage].toUpperCase()}` : ""}</span>
    <div className="design-agent-text"><Markdown text={data.body} /></div>
    {data.question ? <div className="design-question"><I.IconChat size={11} /> Open questions for you</div> : null}
    {data.stage === "directions" ? <button className="btn tiny" onClick={() => ctx.open({ kind: "design.canvas" })}>Open the design canvas <I.IconArrowRight size={11} /></button> : null}
  </div>;
}
