import type { DesignVisualOption } from "@autopilot/contracts";
import { designPreviewDocument } from "../../components/DesignProposalViewer";
import { Markdown } from "../../components/Markdown";
import * as I from "../../components/icons";
import type { WidgetCtx } from "./registry";

export interface DesignOptionData {
  option: DesignVisualOption;
  index: number;
  chosen: boolean;
  canPick: boolean;
  handedOff: boolean;
}

/**
 * One design option at gallery size. Choosing calls `decide(option.id, "pick")`;
 * referencing and full screen call `open({ kind: "design.option" })`.
 */
export function DesignOptionCard({ data, ctx }: { data: DesignOptionData; ctx: WidgetCtx }) {
  const { option, index, chosen, canPick, handedOff } = data;
  const busy = ctx.busy;
  const onPick = () => ctx.decide(option.id, "pick");
  const onReference = () => ctx.open({ kind: "design.option", id: option.id, mode: "reference" });
  const onExpand = () => ctx.open({ kind: "design.option", id: option.id, mode: "expand" });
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
