import type { ProjectTaskStatus } from "@autopilot/contracts";
import type { Db } from "../db";
import { trackerDriver, type DeliveryTicket } from "./trackers";

export type { DeliveryTicket };

type Row = Record<string, any>;

/**
 * Read the ticket identity that a planning task already carries.
 *
 * The tracker the task came from reads it, from the same fields its sync
 * writes, so the pull-request template and the issue sync cannot disagree
 * about which ticket a branch belongs to.
 */
export function ticketForProjectTask(task: Row, repositorySlug: string | null): DeliveryTicket | null {
  return trackerDriver(task?.external_source)?.ticket?.(task, repositorySlug) ?? null;
}

/**
 * The tracker's own closing keyword.
 *
 * A merge closes a completed ticket (`Closes #N`, `Fixes KEY`). Partial work
 * must not claim completion, so it uses the non-closing form (`Part of #N`,
 * `Refs KEY`); the ticket is closed by the final delivery or by the board's
 * provider-confirmed merge.
 */
export function deliveryClosingPhrase(ticket: DeliveryTicket, partial: boolean): string {
  return partial ? ticket.partOf : ticket.closes;
}

const CLOSING_LINE =
  /^(?:closes|fixes|part of|refs)\s+(?:#\d+|[a-z0-9_.-]+\/[a-z0-9_.-]+#\d+|[a-z][a-z0-9_]*-\d+)\s*$/i;

function withoutDeliveryLines(body: string): string {
  return body
    .split(/\r?\n/)
    .filter((line) => !CLOSING_LINE.test(line.trim()))
    .join("\n")
    .trimEnd();
}

/**
 * Apply the ticket template to a resolved change request.
 *
 * The title carries the ticket reference so a reviewer can identify the work
 * from the pull-request list alone. The body links the ticket and ends with the
 * provider-native phrase. Any phrase the agent wrote itself is replaced, which
 * keeps a partial PR from accidentally closing a ticket through a stale
 * "Closes" line.
 */
export function withDeliveryTicket(
  change: { title: string; body: string; draft: boolean },
  ticket: DeliveryTicket,
  partial: boolean,
): { title: string; body: string; draft: boolean } {
  const title = change.title.includes(ticket.reference)
    ? change.title
    : `${change.title} (${ticket.reference})`;
  const body = withoutDeliveryLines(change.body);
  const ticketLine = ticket.url
    ? `Ticket: [${ticket.reference}](${ticket.url})`
    : `Ticket: ${ticket.reference}`;
  const hasTicketLine = /^ticket:\s/i.test(body);
  const parts = [body];
  if (!hasTicketLine) parts.push("", ticketLine);
  parts.push("", deliveryClosingPhrase(ticket, partial));
  return { ...change, title, body: parts.join("\n").trim() };
}

/**
 * Whether another workstream on the same planning task still has undelivered
 * work. If so, this PR is a partial delivery and must not close the ticket.
 */
export async function isPartialDelivery(
  db: Db,
  workstreamId: string,
  projectTaskId: string | null | undefined,
): Promise<boolean> {
  if (!projectTaskId) return false;
  const row = await db.one<Row>(
    `select count(*)::int as n from workstreams
      where project_task_id = $1 and id <> $2 and archived = false
        and status not in ('done', 'cancelled')`,
    [projectTaskId, workstreamId],
  );
  return Number(row?.n ?? 0) > 0;
}

const NEXT_STATUSES: Record<"in_review" | "done", ProjectTaskStatus[]> = {
  in_review: ["backlog", "planned", "in_progress"],
  done: ["backlog", "planned", "in_progress", "in_review"],
};

/**
 * Advance a planning task from a real delivery event.
 *
 * Only a provider-confirmed merge (or the local provider's explicit integrate)
 * may move a card to Done. A finished run, a completed workstream or a
 * projection rebuild must never call this with `done`: those prove the branch
 * exists, not that the change was delivered. Cancelled cards are terminal and
 * are never silently completed.
 */
export async function advanceProjectTaskForDelivery(
  db: Db,
  taskId: string | null | undefined,
  next: "in_review" | "done",
): Promise<boolean> {
  if (!taskId) return false;
  const task = await db.one<Row>(`select id, status from project_tasks where id = $1`, [taskId]);
  if (!task) return false;
  const current = String(task.status ?? "");
  if (current === next || current === "cancelled") return false;
  if (!NEXT_STATUSES[next].includes(current as ProjectTaskStatus)) return false;

  const order = await db.one<Row>(
    `select coalesce(max(sort_order), -1) + 1 as next from project_tasks where status = $1`,
    [next],
  );
  await db.rows(
    `update project_tasks
        set status = $2, sort_order = $3, updated_at = now()
      where id = $1`,
    [taskId, next, Number(order?.next ?? 0)],
  );
  return true;
}
