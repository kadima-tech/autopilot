import { designPreviewDocument } from "../../components/DesignProposalViewer";
import * as I from "../../components/icons";
import type { DesignOptionData } from "./DesignOptionCard";
import type { WidgetCtx } from "./registry";

/** One design option at canvas size; the same ctx calls as `DesignOptionCard`. */
export function CanvasOption({ data, ctx }: { data: DesignOptionData; ctx: WidgetCtx }) {
  const { option, index, chosen, canPick, handedOff } = data;
  const busy = ctx.busy;
  const onPick = () => ctx.decide(option.id, "pick");
  const onReference = () => ctx.open({ kind: "design.option", id: option.id, mode: "reference" });
  const onExpand = () => ctx.open({ kind: "design.option", id: option.id, mode: "expand" });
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
