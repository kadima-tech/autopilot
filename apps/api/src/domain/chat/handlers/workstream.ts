import {
  chatEntriesFromEvents,
  WORKSTREAM_ACTIVITY_TYPES,
  workstreamProjection,
  type ChatRef,
  type ChatTurnState,
} from "@autopilot/contracts";
import type { Db } from "../../../db";
import type { CommandService } from "../../commands";
import type { EventStore } from "../../store";
import { ChatError, STEER_REASON, type ChatDecideInput, type ChatHandler, type ChatResult, type ChatSendInput } from "../engine";
import { decideApproval, unwrap } from "./approval";

type Row = Record<string, any>;

/** Workstream chat: follow-ups, steering interrupts and approvals, all through CommandService. */
export class WorkstreamChatHandler implements ChatHandler {
  readonly surfaces = ["workstream"] as const;
  readonly busyMessage = "The agent is still working on this workstream.";
  /** Messages sent during a run wait above the composer; the user cancels or sends them now. */
  readonly pendingMessages = true;

  constructor(private db: Db, private store: EventStore, private commands: CommandService) {}

  async assertExists(ref: ChatRef) {
    if (!(await this.db.one(`select id from workstreams where id = $1`, [ref.id]))) throw new ChatError("Unknown workstream", 404);
  }

  /** The engine delivers a message once the workstream is free, so this starts the follow-up run. */
  async enqueue(ref: ChatRef, input: ChatSendInput): Promise<ChatResult> {
    return unwrap(
      await this.commands.messageWorkstream(ref.id, input.text, input.attachments ?? [], input.actorId ?? "local-user", input.interrupt === true),
    );
  }

  /** A steer keeps the run's partial work; Stop cancels it outright. */
  async stop(ref: ChatRef, active: Row, reason?: string) {
    const result =
      reason === STEER_REASON
        ? await this.commands.interruptWorkstreamRun(ref.id, String(active.id), "local-user")
        : await this.commands.execute({ type: "run.cancel", payload: { runId: String(active.id) } });
    unwrap(result);
  }

  async decide(ref: ChatRef, input: ChatDecideInput): Promise<ChatResult> {
    if (input.widget !== "approval") throw new ChatError(`A workstream has no ${input.widget} decisions.`);
    return decideApproval(this.db, this.commands, ref, input, "workstream_id");
  }

  async project(ref: ChatRef, page: { before?: number; limit: number; turn: ChatTurnState | null }) {
    const stored = await this.store.readChat(ref, {
      before: page.before,
      limit: page.limit,
      alignActivity: WORKSTREAM_ACTIVITY_TYPES,
    });
    return {
      entries: chatEntriesFromEvents(workstreamProjection, stored.events, { live: page.turn?.status === "running" }),
      hasOlder: stored.hasMore,
    };
  }
}
