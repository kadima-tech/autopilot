import {
  chatEntriesFromDesignEvents,
  designGateForStage,
  WORKSTREAM_ACTIVITY_TYPES,
  type ChatRef,
  type ChatTurnState,
} from "@autopilot/contracts";
import type { Db } from "../../../db";
import type { CommandService } from "../../commands";
import type { DesignAgentService } from "../../design-agent";
import { loadDesignReviewView } from "../../design-review";
import type { EventStore } from "../../store";
import { ChatError, type ChatDecideInput, type ChatHandler, type ChatResult, type ChatSendInput } from "../engine";
import { decideApproval, unwrap } from "./approval";

type Row = Record<string, any>;

export interface DesignStopSink {
  cancelTurn(surface: "design", turnId: string): Promise<unknown>;
}

/** Design review chat: replies run the next stage; gates and option picks keep their commands. */
export class DesignChatHandler implements ChatHandler {
  readonly surfaces = ["design"] as const;
  readonly busyMessage = "Wait for the design agent to finish before sending another message.";

  constructor(
    private db: Db,
    private store: EventStore,
    private commands: CommandService,
    private runtime: () => DesignStopSink | null,
    private design: DesignAgentService | null = null,
  ) {}

  async assertExists(ref: ChatRef) {
    if (!(await this.db.one(`select id from design_reviews where id = $1`, [ref.id]))) throw new ChatError("Unknown design review", 404);
  }

  async enqueue(ref: ChatRef, input: ChatSendInput): Promise<ChatResult> {
    const text = input.text.trim();
    if (!text && !input.attachments?.length) throw new ChatError("Write a message first");
    return unwrap(
      await this.commands.sendDesignMessageNow({
        reviewId: ref.id,
        text,
        attachments: input.attachments ?? [],
        ...(input.adapter ? { harness: input.adapter } : {}),
        ...(input.model ? { model: input.model } : {}),
        ...(input.profileId ? { profileId: input.profileId } : {}),
      }),
    );
  }

  async stop(_ref: ChatRef, active: Row) {
    const runtime = this.runtime();
    if (runtime) await runtime.cancelTurn("design", String(active.id));
    else await this.design?.cancel(String(active.id));
  }

  async decide(ref: ChatRef, input: ChatDecideInput): Promise<ChatResult> {
    const actor = input.actorId ?? "local-user";
    // A design run's tool call waits on the same approval card as an engineering run's.
    if (input.widget === "approval") return decideApproval(this.db, this.commands, ref, input, "review_id");
    if (input.widget === "design.gate") {
      const version = await this.db.one<Row>(`select stage from design_versions where id = $1 and review_id = $2`, [input.targetId, ref.id]);
      if (!version) throw new ChatError("Design version not found in this review", 404);
      const gate = designGateForStage(version.stage);
      if (!gate) throw new ChatError("This design stage has no gate.");
      if (input.decision !== "approved" && input.decision !== "rejected") throw new ChatError("A design gate is approved or rejected.");
      return unwrap(
        await this.commands.execute(
          {
            type: "design.gate.decide",
            payload: {
              reviewId: ref.id,
              gate,
              decision: input.decision,
              versionId: input.targetId,
              ...(input.ids?.[0] ? { directionId: input.ids[0] } : {}),
              note: input.note ?? "",
            },
          },
          actor,
        ),
      );
    }
    if (input.widget === "design.options") {
      if (input.decision !== "pick") throw new ChatError("A design option is picked.");
      return unwrap(
        await this.commands.execute({ type: "design.design.pick", payload: { reviewId: ref.id, optionId: input.targetId, note: input.note ?? "" } }, actor),
      );
    }
    throw new ChatError(`A design chat has no ${input.widget} decisions.`);
  }

  async project(ref: ChatRef, page: { before?: number; limit: number; turn: ChatTurnState | null }) {
    const review = await loadDesignReviewView(this.db, ref.id);
    if (!review) throw new ChatError("Unknown design review", 404);
    const [stored, userTurns] = await Promise.all([
      this.store.readChat(ref, {
        before: page.before,
        limit: page.limit,
        alignActivity: WORKSTREAM_ACTIVITY_TYPES,
      }),
      this.db.rows<{ turn_id: string | null }>(
        `select distinct turn_id from events
          where chat_surface = 'design' and chat_id = $1 and type = 'user.message'`,
        [ref.id],
      ),
    ]);
    return {
      entries: chatEntriesFromDesignEvents(review, stored.events, {
        live: page.turn?.status === "running",
        latestPage: page.before === undefined,
        storedUserTurns: new Set(
          userTurns.map((row) => row.turn_id).filter((turnId): turnId is string => Boolean(turnId)),
        ),
      }),
      hasOlder: stored.hasMore,
    };
  }
}
