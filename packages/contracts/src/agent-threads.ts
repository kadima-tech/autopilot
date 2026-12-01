/**
 * Agent threads: one agent asks another a question and gets its reply, in a
 * sub-thread of their own. The Head of Product asks a project's PM; a PM asks
 * one of its workstreams' workers.
 *
 * The exchange never takes over either agent's main conversation with the
 * user. Each main conversation holds one `agent.thread` line per exchange,
 * which names the two agents and where the exchange stands and carries no
 * message; the app opens the thread behind it. The reply reaches the asking
 * agent as an `agent.reply` row its next turn reads and the transcript does
 * not show.
 *
 * A message one agent sends another carries its author (`from`), so the
 * receiving agent and the app tell it apart from the user's own words.
 */

import { z } from "zod";
import { Id } from "./attachments";

/** Who takes part in an agent thread. */
export type AgentPartyKind = "head_of_product" | "pm" | "workstream";

export interface AgentParty {
  kind: AgentPartyKind;
  /** How the app and the other agent name it: "Head of Product", "Atlas PM", "Worker: Fix the login loop". */
  name: string;
}

/**
 * `waiting`: queued until the answering agent is free. `asked`: it is
 * answering. `answered`: the reply is in. `failed`: there will be no reply,
 * and the thread says why.
 */
export type AgentExchangeStatus = "waiting" | "asked" | "answered" | "failed";

/** One message of a thread, as the app shows it under the agent-to-agent header. */
export interface AgentThreadMessage {
  exchangeId: string;
  role: "question" | "reply";
  from: AgentParty;
  text: string;
  at: string;
  /** A reply that is the reason there is none: the answering turn failed or was stopped. */
  failed: boolean;
}

/**
 * The `agent.thread` widget's data: one exchange's line in a main
 * conversation, with the whole thread between the two agents behind it.
 */
export interface AgentThreadView {
  threadId: string;
  /** The exchange this line stands for. */
  exchangeId: string;
  asker: AgentParty;
  answerer: AgentParty;
  status: AgentExchangeStatus;
  /** Every message of the thread, oldest first; the app shows them only when the user opens it. */
  messages: AgentThreadMessage[];
}

/** The row a main conversation keeps for one exchange: `{ threadId, exchangeId }`, no message. */
export const AGENT_THREAD_EVENT = "agent.thread";
/** The reply as the asking agent's next turn reads it; no transcript shows it. */
export const AGENT_REPLY_EVENT = "agent.reply";

/** The author an agent's message to another agent carries on its stored row (`payload.from`). */
export interface AgentAuthor {
  kind: "agent";
  role: AgentPartyKind;
  name: string;
}

const PARTY_KINDS = ["head_of_product", "pm", "workstream"] as const satisfies readonly AgentPartyKind[];

/** `payload.from` on a stored message another agent wrote. */
export const AgentAuthorSchema = z.object({
  kind: z.enum(["agent"]),
  role: z.enum(PARTY_KINDS),
  name: z.string().trim().min(1).max(200),
});

/** `payload.agentThread` on an agent's question to a worker: the exchange it opens. */
export const AgentThreadRefSchema = z.object({ threadId: Id, exchangeId: Id });

/** The agent that wrote a stored message, or null when the user (or the platform) did. */
export function agentAuthor(payload: unknown): AgentAuthor | null {
  const from = payload && typeof payload === "object" ? (payload as { from?: unknown }).from : undefined;
  if (!from || typeof from !== "object") return null;
  const { kind, role, name } = from as Record<string, unknown>;
  if (kind !== "agent" || typeof name !== "string" || !name.trim()) return null;
  if (!(PARTY_KINDS as readonly unknown[]).includes(role)) return null;
  return { kind: "agent", role: role as AgentPartyKind, name: name.trim() };
}
