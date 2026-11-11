import * as I from "../../components/icons";
import type { WidgetCtx } from "./registry";

export interface PlanningActionOutcomeData {
  actionId: string;
  title: string;
}

/** The result of an applied or failed action, linking to it in the decisions panel. */
export function PlanningActionOutcome({ data, ctx }: { data: PlanningActionOutcomeData; ctx: WidgetCtx }) {
  return <button className="planning-action-link" onClick={()=>ctx.open({kind:"focus",focus:{panel:"decision",actionId:data.actionId,reason:"Review the action outcome"}})}>{data.title} <I.IconChevronRight size={11}/></button>;
}
