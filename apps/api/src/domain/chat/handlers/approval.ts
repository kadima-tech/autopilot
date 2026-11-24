import type { ChatRef } from "@autopilot/contracts";
import type { Db } from "../../../db";
import type { CommandResult, CommandService } from "../../commands";
import { ChatError, type ChatDecideInput, type ChatResult } from "../engine";

/** A command's result as a chat result; a refusal becomes the chat's error. */
export function unwrap(result: CommandResult): ChatResult {
  if (!result.ok) throw new ChatError(result.error ?? "The command failed");
  return result.result ?? {};
}

/**
 * Approve or deny an approval card from a chat. The approval must belong to
 * this chat: a workstream's, a design review's (a design run's tool call), or
 * a PM, breakout or canvas conversation's (recorded on the approval's scope).
 */
export async function decideApproval(
  db: Db,
  commands: CommandService,
  ref: ChatRef,
  input: ChatDecideInput,
  owner: "workstream_id" | "review_id" | "conversation",
): Promise<ChatResult> {
  const column = owner === "conversation" ? `scope->'chat'->>'id'` : owner;
  const approval = await db.one<Record<string, unknown>>(`select ${column} as owner from approvals where id = $1`, [input.targetId]);
  const where = owner === "review_id" ? "design" : owner === "workstream_id" ? "workstream" : "conversation";
  if (!approval || approval.owner !== ref.id) throw new ChatError(`Approval not found in this ${where}`, 404);
  if (input.decision !== "approved" && input.decision !== "denied") throw new ChatError("An approval is approved or denied.");
  return unwrap(
    await commands.execute(
      { type: "approval.resolve", payload: { approvalId: input.targetId, decision: input.decision, note: input.note } },
      input.actorId ?? "local-user",
    ),
  );
}
