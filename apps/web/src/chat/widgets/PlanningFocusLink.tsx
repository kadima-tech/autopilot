import type { PlanningFocus } from "@autopilot/contracts";
import * as I from "../../components/icons";
import type { WidgetCtx } from "./registry";

/** The PM pointing at context; opening it moves the side panel there. */
export function PlanningFocusLink({ data, ctx }: { data: { focus: PlanningFocus }; ctx: WidgetCtx }) {
  return <button className="planning-focus-link" onClick={()=>ctx.open({kind:"focus",focus:data.focus})}><I.IconPanel size={12}/> {data.focus.reason} <I.IconChevronRight size={11}/></button>;
}
