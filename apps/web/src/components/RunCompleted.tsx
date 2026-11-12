import type { StoredEvent } from "@autopilot/contracts";
import { RunCompleted } from "../chat/widgets/RunCompleted";

export { runDiffstatLabel } from "../chat/widgets/RunCompleted";

/**
 * Run ids that already streamed a user-facing answer.
 *
 * A run's summary is derived from that same answer (capped at 240 characters)
 * for the pull-request body. Re-rendering it after completion therefore posts a
 * second, truncated copy of the reply in the activity log.
 */
export function runsWithAgentAnswer(events: StoredEvent[]): Set<string> {
  const answered = new Set<string>();
  for (const event of events) {
    if (event.type !== "agent.message" || !event.runId) continue;
    const text = (event.payload as Record<string, unknown>).text;
    if (typeof text === "string" && text.trim()) answered.add(event.runId);
  }
  return answered;
}

export function RunCompletedEvent({ event, hasAnswer }: { event: StoredEvent; hasAnswer: boolean }) {
  return <RunCompleted data={{ payload: event.payload as Record<string, unknown>, hasAnswer }} />;
}
