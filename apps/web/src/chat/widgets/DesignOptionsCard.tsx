import type { DesignVisualOption } from "@autopilot/contracts";
import { CanvasOption } from "./CanvasOption";
import type { WidgetCtx } from "./registry";

export interface DesignOptionsCardData {
  options: DesignVisualOption[];
  chosenId?: string | null;
  /** Defaults to "nothing chosen yet"; the surface still refuses a stale pick. */
  canPick?: boolean;
  handedOff?: boolean;
}

/** A stage's set of options in the conversation, at canvas size. */
export function DesignOptionsCard({ data, ctx }: { data: DesignOptionsCardData; ctx: WidgetCtx }) {
  const chosenId = data.chosenId ?? null;
  const handedOff = data.handedOff ?? false;
  const canPick = data.canPick ?? (!chosenId && !handedOff);
  return <div className="design-canvas-grid">
    {data.options.map((option, index) => <CanvasOption key={option.id} ctx={ctx}
      data={{ option, index, chosen: chosenId === option.id, canPick, handedOff }} />)}
  </div>;
}
