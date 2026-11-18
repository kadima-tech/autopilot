import { CHAT_AGENT_STREAM_TYPES } from "@autopilot/contracts";

const PLANNING_OPERATIONS: Record<string, string> = {
  context: "Reviewing project context",
  focus: "Highlighting an item for you",
  action: "Preparing a project change",
  plan: "Updating the project plan",
};

/** What the agent is doing, in words safe to show beside a PM answer; null when the event says nothing useful. */
function agentIntent(type: string, payload: Record<string, any>): string | null {
  if (type !== "run.progress" && type !== "tool.call") return null;
  const args = payload.args && typeof payload.args === "object" ? payload.args : {};
  const command = String(args.command ?? args.cmd ?? (typeof payload.args === "string" ? payload.args : ""));
  const operation = command.match(/autopilot\s+planning\s+(context|focus|action|plan)\b/)?.[1];
  const message = operation ? PLANNING_OPERATIONS[operation]! : type === "run.progress" ? String(payload.message ?? "") : "";
  return message && !/^(bash|shell|working|agent progress)$/i.test(message.trim()) ? message.slice(0, 500) : null;
}

/**
 * The rows an intent-only chat (PM, breakout, Head of Product) stores for one
 * streamed worker event: the raw event, which only the chat store keeps, and
 * the `agent.progress` line its transcript shows instead of shell arguments.
 * `agent.message` is left to the caller, which decides when an answer is published.
 */
export function agentStreamRows(type: string, raw: unknown): Array<{ type: string; payload: Record<string, any> }> {
  const payload: Record<string, any> = raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {};
  const rows: Array<{ type: string; payload: Record<string, any> }> = [];
  if (type !== "agent.message" && CHAT_AGENT_STREAM_TYPES.has(type)) rows.push({ type, payload });
  const intent = agentIntent(type, payload);
  if (intent) rows.push({ type: "agent.progress", payload: { message: intent } });
  return rows;
}
