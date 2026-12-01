import { randomUUID } from "node:crypto";
import type { ChatRef, ChatTurnState } from "@autopilot/contracts";
import type { Db } from "../../../db";
import { PLANNING_SURFACES, planningChatRef, type PlanningService } from "../../planning";
import type { CommandService } from "../../commands";
import { ChatError, type ChatDecideInput, type ChatHandler, type ChatResult, type ChatSendInput } from "../engine";
import { decideApproval } from "./approval";
import { headOfProductAuthor } from "../../agent-threads";

type Row = Record<string, any>;

export interface PlanningStopSink {
  cancelPlanningRun(runId: string, runtimeId: string | null): void;
}

/** PM, breakout and canvas agent chats, through PlanningService. */
export class PlanningChatHandler implements ChatHandler {
  readonly surfaces = PLANNING_SURFACES;
  readonly busyMessage = "The PM is still responding. Wait or stop this turn before sending another message.";
  /** Messages sent during a PM turn queue or steer through the engine. */
  readonly pendingMessages = true;

  constructor(private db: Db, private planning: PlanningService, private runtime: () => PlanningStopSink | null, private commands?: CommandService) {}

  async assertExists(ref: ChatRef) {
    const c = await this.db.one<Row>(`select kind from planning_conversations where id = $1`, [ref.id]);
    if (!c || planningChatRef(ref.id, c.kind).surface !== ref.surface) throw new ChatError("Conversation not found", 404);
  }

  async existing(ref: ChatRef, requestKey: string): Promise<ChatResult | null> {
    const turn = await this.db.one<Row>(`select id from chat_turns where conversation_id = $1 and request_key = $2`, [ref.id, requestKey]);
    return turn ? { turnId: String(turn.id) } : null;
  }

  async enqueue(ref: ChatRef, input: ChatSendInput): Promise<ChatResult> {
    return this.planning.message(ref.id, {
      text: input.text,
      attachments: input.attachments ?? [],
      requestId: input.requestKey ?? randomUUID(),
      ...(input.adapter ? { adapter: input.adapter } : {}),
      ...(input.model ? { model: input.model } : {}),
      ...(input.profileId ? { profileId: input.profileId } : {}),
    // The Head of Product's instructions say they are its, not the user's, even after waiting as pending.
    }, { delivery: input.delivery, from: headOfProductAuthor(input.requestKey) });
  }

  async stop(ref: ChatRef, _active?: Row, reason?: string) {
    const turn = await this.planning.cancel(ref.id, reason);
    if (turn) this.runtime()?.cancelPlanningRun(String(turn.id), turn.runtime_id ? String(turn.runtime_id) : null);
  }

  async decide(ref: ChatRef, input: ChatDecideInput): Promise<ChatResult> {
    // A PM's fetch or a canvas agent's command waits on the same approval card as an engineering run's.
    if (input.widget === "approval" && this.commands) return decideApproval(this.db, this.commands, ref, input, "conversation");
    const apply = input.decision === "apply" || input.decision === "approve";
    if (!apply && input.decision !== "dismiss" && input.decision !== "reject") throw new ChatError("A PM decision is apply or dismiss.");
    if (input.widget === "planning.action") {
      const action = await this.db.one(`select id from planning_actions where id = $1 and conversation_id = $2`, [input.targetId, ref.id]);
      if (!action) throw new ChatError("Action not found in this conversation", 404);
      return (apply ? await this.planning.applyAction(input.targetId) : await this.planning.dismiss(input.targetId)) as ChatResult;
    }
    if (input.widget === "planning.refinement") {
      const session = await this.db.one(`select id from note_refinement_sessions where id = $1 and conversation_id = $2`, [input.targetId, ref.id]);
      if (!session) throw new ChatError("Refinement session not found in this conversation", 404);
      return (await this.planning.decideRefinement(ref.id, input.targetId, apply ? "approve" : "reject", input.ids)) as ChatResult;
    }
    throw new ChatError(`A ${ref.surface} chat has no ${input.widget} decisions.`);
  }

  async project(ref: ChatRef, page: { before?: number; limit: number; turn: ChatTurnState | null }) {
    const view = await this.planning.chatEntries(ref, { before: page.before, limit: page.limit });
    return { entries: view.entries, hasOlder: view.hasOlder };
  }
}
