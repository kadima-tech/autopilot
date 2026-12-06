/**
 * What discovery asks the user for before a ticket starts.
 *
 * When discovery blocks on a repository the project does not have, or on a
 * value it lacks, the Project Lead raises the request through the flows the
 * PM already uses: the add-repository approval card and the configuration
 * request. The ticket stays unstarted; once everything asked for is granted
 * it starts again, and a declined repository leaves it blocked with the
 * reason on its discovery record.
 *
 * The planning service implements the requests (it owns those flows) and
 * registers itself here, the way the command service registers the start.
 */

import type { Db } from "../db";

/** One thing the user can grant, as discovery's blocker names it. */
export type TicketRequest =
  | { kind: "repository"; forge: string; fullName: string }
  | { kind: "config"; key: string; name: string; purpose: string; scope: "project" | "account"; secret: boolean };

export interface TicketRequester {
  /** Raise the requests for a ticket; returns one line per request that reached the user. */
  request(projectId: string, taskId: string, requests: TicketRequest[]): Promise<string[]>;
  /** A repository was linked or a value saved: start the tickets whose requests are all granted. */
  resume(projectId: string): Promise<void>;
}

let requester: TicketRequester | null = null;

export function setTicketRequester(next: TicketRequester | null): void {
  requester = next;
}

/** The requests in a blocked verdict's blockers, read leniently from the event payload. */
export function requestsOf(blockers: unknown): TicketRequest[] {
  if (!Array.isArray(blockers)) return [];
  const found: TicketRequest[] = [];
  for (const blocker of blockers) {
    const request = (blocker as { request?: Record<string, unknown> } | null)?.request;
    if (!request || typeof request !== "object") continue;
    if (request.kind === "repository" && typeof request.forge === "string" && typeof request.fullName === "string") {
      found.push({ kind: "repository", forge: request.forge, fullName: request.fullName });
    } else if (request.kind === "config" && typeof request.key === "string" && typeof request.name === "string") {
      found.push({
        kind: "config",
        key: request.key,
        name: request.name,
        purpose: typeof request.purpose === "string" ? request.purpose : "",
        scope: request.scope === "account" ? "account" : "project",
        secret: request.secret !== false,
      });
    }
  }
  return found;
}

/** Ask the user for what a blocked ticket lacks and record what was asked on its discovery. */
export async function requestForTicket(db: Db, projectId: string, taskId: string, requests: TicketRequest[]): Promise<string[]> {
  if (!requester || requests.length === 0) return [];
  const asked = await requester.request(projectId, taskId, requests);
  if (asked.length) {
    await db.rows(`update project_tasks set discovery = jsonb_set(discovery, '{asked}', $2::jsonb), updated_at = now() where id = $1 and discovery is not null`, [
      taskId,
      JSON.stringify(asked),
    ]);
  }
  return asked;
}

/** A grant happened; start whatever it unblocked. */
export async function ticketAccessChanged(projectId: string): Promise<void> {
  await requester?.resume(projectId);
}

/** The reason a declined request leaves on the ticket's discovery record. */
export async function recordDeclined(db: Db, taskId: string, what: string): Promise<void> {
  const reason = `You declined ${what}. The ticket stays unstarted until it is available; link it or start the ticket again.`;
  await db.rows(
    `update project_tasks set discovery = jsonb_set(discovery, '{missingAccess}', $2::jsonb), updated_at = now()
      where id = $1 and discovery->>'status' = 'blocked'`,
    [taskId, JSON.stringify(reason)],
  );
}
