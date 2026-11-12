import { PlanningActionCard, type PlanningActionCardData } from "./PlanningActionCard";
import { PlanningActionOutcome, type PlanningActionOutcomeData } from "./PlanningActionOutcome";
import type { WidgetCtx } from "./registry";

export type PlanningActionEntryData =
  | ({ kind: "proposal" } & PlanningActionCardData)
  | ({ kind: "outcome" } & PlanningActionOutcomeData);

/** A `planning.action` entry: a proposal card inline in the conversation, or an outcome link. */
export function PlanningActionEntry({ data, ctx }: { data: PlanningActionEntryData; ctx: WidgetCtx }) {
  if (data.kind === "outcome") return <PlanningActionOutcome data={data} ctx={ctx} />;
  return <div className="planning-actions"><PlanningActionCard data={data} ctx={ctx} /></div>;
}
