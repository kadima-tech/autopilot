import type { Db } from "../db";

/**
 * A workstream's conversation as plain text: what the person asked and what
 * the agent said, oldest first. A node that follows a workstream (a node
 * linked to `pr.merged`, for one) reads it to see what the agent did and
 * decided, not only the code it left.
 *
 * Tool and activity events are left out; the transcript is the dialogue. When
 * it is longer than `maxChars`, the start (the task) and the end (how it
 * finished) are kept and the middle is marked as cut.
 */
export async function workstreamTranscript(db: Db, workstreamId: string, options: { maxChars?: number } = {}): Promise<string> {
  const maxChars = Math.max(1_000, options.maxChars ?? 24_000);
  const rows = await db.rows<{ type: string; text: string | null }>(
    `select type, payload->>'text' as text from events
      where chat_surface = 'workstream' and chat_id = $1 and type in ('user.message', 'agent.message')
      order by seq asc`,
    [workstreamId],
  );
  const lines = rows
    .map((row) => ({ who: row.type === "user.message" ? "User" : "Agent", text: (row.text ?? "").trim() }))
    .filter((line) => line.text)
    .map((line) => `${line.who}: ${line.text}`);
  return clip(lines.join("\n\n"), maxChars);
}

/** `text`, or its first and last halves with a marker where the middle was cut. */
export function clip(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text;
  const half = Math.floor((maxChars - 40) / 2);
  return `${text.slice(0, half)}\n\n[… ${text.length - half * 2} characters cut …]\n\n${text.slice(-half)}`;
}
