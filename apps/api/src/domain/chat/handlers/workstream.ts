import { chatEntriesFromEvents, workstreamProjection, type ChatRef, type ChatTurnState } from "@autopilot/contracts";
import type { Db } from "../../../db";
import type { CommandResult, CommandService } from "../../commands";
import type { EventStore } from "../../store";
import { ChatError, type ChatDecideInput, type ChatHandler, type ChatResult, type ChatSendInput } from "../engine";

type Row = Record<string, any>;

function unwrap(result: CommandResult): ChatResult {
  if (!result.ok) throw new ChatError(result.error ?? "The command failed");
  return result.result ?? {};
}

/** Workstream chat: follow-ups, steering interrupts and approvals, all through CommandService. */
export class WorkstreamChatHandler implements ChatHandler {
  readonly surfaces = ["workstream"] as const;
  readonly busyMessage = "The agent is still working on this workstream.";

  constructor(private db: Db, private store: EventStore, private commands: CommandService) {}

  async assertExists(ref: ChatRef) {
    if (!(await this.db.one(`select id from workstreams where id = $1`, [ref.id]))) throw new ChatError("Unknown workstream", 404);
  }

  /** A busy workstream records the message for its next turn (or interrupts); CommandService decides which. */
  async enqueue(ref: ChatRef, input: ChatSendInput): Promise<ChatResult> {
    return unwrap(
      await this.commands.messageWorkstream(ref.id, input.text, input.attachments ?? [], input.actorId ?? "local-user", input.interrupt === true),
    );
  }

  async stop(_ref: ChatRef, active: Row) {
    unwrap(await this.commands.execute({ type: "run.cancel", payload: { runId: String(active.id) } }));
  }

  async decide(ref: ChatRef, input: ChatDecideInput): Promise<ChatResult> {
    if (input.widget !== "approval") throw new ChatError(`A workstream has no ${input.widget} decisions.`);
    const approval = await this.db.one<Row>(`select workstream_id from approvals where id = $1`, [input.targetId]);
    if (!approval || approval.workstream_id !== ref.id) throw new ChatError("Approval not found in this workstream", 404);
    if (input.decision !== "approved" && input.decision !== "denied") throw new ChatError("An approval is approved or denied.");
    return unwrap(
      await this.commands.execute(
        { type: "approval.resolve", payload: { approvalId: input.targetId, decision: input.decision, note: input.note } },
        input.actorId ?? "local-user",
      ),
    );
  }

  async project(ref: ChatRef, page: { before?: number; limit: number; turn: ChatTurnState | null }) {
    const stored = await this.store.readChat(ref, { before: page.before, limit: page.limit });
    // A run stays `leased` for as long as a worker holds it; nothing moves it to `running`.
    const live = page.turn?.status === "leased" || page.turn?.status === "running";
    return {
      entries: chatEntriesFromEvents(workstreamProjection, stored.events, { live }),
      hasOlder: stored.hasMore,
    };
  }
}
