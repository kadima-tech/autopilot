import { DesignAgentMessage, type DesignAgentMessageData } from "./DesignAgentMessage";
import type { WidgetCtx } from "./registry";

/** The agent's open questions: its message, flagged as waiting on the user. */
export function DesignQuestion({ data, ctx }: { data: Omit<DesignAgentMessageData, "question">; ctx: WidgetCtx }) {
  return <DesignAgentMessage data={{ ...data, question: true }} ctx={ctx} />;
}
