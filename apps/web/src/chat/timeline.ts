import type { ChatEntry, StoredEvent } from "@autopilot/contracts";

/*
 * Small presentation helpers for chat timelines. Grouping and ordering live in
 * the contracts projection (`chatEntriesFromEvents`), the one core every
 * surface and client shares.
 */

export function clock(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

/**
 * The first task row is the objective the workstream opened with, unless a user
 * message came first: an imported transcript's prompt is already a
 * user.message, and so is the message that triggered a follow-up task.
 */
export function firstTaskPromptSeq(events: StoredEvent[]): number | null {
  const task = events.find((event) => event.type === "task.created");
  if (!task) return null;
  const earlierMessage = events.find(
    (event) => event.type === "user.message" && event.seq < task.seq,
  );
  return earlierMessage ? null : task.seq;
}

export function taskPromptText(payload: Record<string, any>): string {
  return String(payload.objective ?? "").trim() || String(payload.title ?? "").trim();
}

export function countLabel(count: number): string {
  return `${count} action${count === 1 ? "" : "s"}`;
}

/** What a row costs to render, roughly: the text it turns into Markdown or a card body. */
export function entryTextWeight(entry: ChatEntry): number {
  const body = (entry.widget?.data as { body?: unknown } | undefined)?.body;
  return (entry.text?.length ?? 0) + (typeof body === "string" ? body.length : 0);
}
