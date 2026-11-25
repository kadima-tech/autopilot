/**
 * What the PM reads about the workers beneath it.
 *
 * A run's stored summary is a short excerpt the worker cuts (see
 * `finalize_run` in the worker kit), so it is never the worker's answer. The
 * answer is the run's final `agent.message` in the workstream transcript. The
 * PM reads it here: the latest reply on every workstream in its context, and
 * a workstream's whole conversation (messages to the worker, each run's final
 * reply) when it asks for one by id.
 */

import type { Db } from "../db";
import { toIso } from "../db";
import { WORKSTREAM_REPLY_EXCERPT } from "./planning-brief";

type Row = Record<string, any>;

/** How much of the newest message an agent reads in a conversation. */
export const LATEST_MESSAGE_LIMIT = 30000;
/** How much of each earlier message an agent reads in a conversation. */
export const EARLIER_MESSAGE_LIMIT = 4000;
/** Clip one conversation message: the newest is read almost whole, older ones as excerpts. */
export function clipMessage(text: string, latest: boolean): string {
  return text.slice(0, latest ? LATEST_MESSAGE_LIMIT : EARLIER_MESSAGE_LIMIT);
}

/** Event types that make up a workstream conversation as the PM reads it. */
export const WORKSTREAM_CONVERSATION_TYPES = ["user.message", "agent.message", "run.failed"];
/** How many conversation entries one read returns; `hasEarlier` says when more exist. */
export const WORKSTREAM_CONVERSATION_LIMIT = 80;
/** The actor prefix the PM's own commands carry, so its messages read as the PM's. */
const PLANNING_ACTOR_PREFIX = "planning:";

export const WORKSTREAM_NOT_IN_PROJECT =
  "Workstream does not belong to this project. Use a workstream id from context.workstreams or context.archivedWorkstreams.";

/**
 * A finished workstream: its change is merged into its base (the projection's
 * `done`). It can still be asked about the work it did, but it never takes on
 * more: new work starts a new workstream.
 */
export function workstreamFinished(workstream: { status?: unknown }): boolean {
  return workstream.status === "done";
}

/** What a PM message to a finished workstream tells its worker before the message itself. */
export const FINISHED_WORKSTREAM_NOTE =
  "Autopilot: this workstream is finished and its change is merged. Answer this from the work you already did. Do not change files, commit or open a change request here; new work gets a new workstream.";

/** A PM message as its workstream's worker receives it: a finished one is only asked, never given work. */
export function pmMessageForWorkstream(workstream: { status?: unknown }, text: string): string {
  return workstreamFinished(workstream) ? `${FINISHED_WORKSTREAM_NOTE}\n\n${text}` : text;
}

const object = (value: unknown): Row => (typeof value === "string" ? JSON.parse(value) : (value as Row) ?? {});

/** A workstream as the PM's context lists it, with the worker's latest reply. */
export function pmWorkstream(workstream: Row, reply: string | null | undefined): Row {
  const run = workstream.latestRun;
  return {
    id: workstream.id,
    projectTaskId: workstream.projectTaskId,
    title: workstream.title,
    status: workstream.status,
    attentions: workstream.attentions,
    latestRun: run
      ? {
          status: run.status,
          adapter: run.adapter,
          model: run.model,
          summary: run.summary?.slice(0, WORKSTREAM_REPLY_EXCERPT) ?? null,
          reply: reply ? reply.slice(0, WORKSTREAM_REPLY_EXCERPT) : null,
          error: run.error?.slice(0, 1000) ?? null,
        }
      : null,
  };
}

/** The final reply each of these workstreams' workers gave, by workstream id. */
export async function latestWorkstreamReplies(db: Db, workstreamIds: string[]): Promise<Map<string, string>> {
  if (workstreamIds.length === 0) return new Map();
  const rows = await db.rows<Row>(
    `select distinct on (chat_id) chat_id, payload from events
      where chat_surface='workstream' and chat_id = any($1::text[]) and type='agent.message'
      order by chat_id, seq desc`,
    [workstreamIds],
  );
  const replies = new Map<string, string>();
  for (const row of rows) {
    const text = object(row.payload).text;
    if (typeof text === "string" && text.trim()) replies.set(String(row.chat_id), text);
  }
  return replies;
}

/**
 * A workstream conversation, oldest first, as the PM reads it. Who said it is
 * explicit: the user, the PM (a message_workstream it sent), the worker, or
 * the platform when a run failed. The newest entry and the worker's newest
 * reply are read almost whole, so a follow-up sent after it never hides it.
 */
export function workstreamMessages(events: Row[]): Row[] {
  const newestReply = events.findLastIndex((event) => event.type === "agent.message");
  return events.map((event, index) => {
    const payload = object(event.payload);
    const latest = index === events.length - 1 || index === newestReply;
    const from =
      event.type === "agent.message"
        ? "worker"
        : event.type === "run.failed"
          ? "platform"
          : String(event.actor_id ?? "").startsWith(PLANNING_ACTOR_PREFIX)
            ? "pm"
            : "user";
    const text = event.type === "run.failed" ? `The run failed: ${String(payload.error ?? "no error was recorded")}` : String(payload.text ?? "");
    return {
      from,
      runId: event.turn_id ?? null,
      at: toIso(event.created_at),
      text: clipMessage(text, latest),
    };
  });
}
