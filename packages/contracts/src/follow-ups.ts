/**
 * Follow-ups: optional recommendations an engineering stream leaves at
 * sign-off ("also worth doing, not part of this change"). They are never
 * blockers. One reading keeps what the agent sends and what the task shows
 * identical.
 */
export const FOLLOW_UP_MAX_COUNT = 8;
export const FOLLOW_UP_MAX_LENGTH = 400;

/** The follow-ups in `value`: trimmed, non-empty, unique, capped in count and length. */
export function cleanFollowUps(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of value) {
    if (typeof item !== "string") continue;
    const text = item.replace(/\s+/g, " ").trim().slice(0, FOLLOW_UP_MAX_LENGTH);
    if (!text || seen.has(text)) continue;
    seen.add(text);
    out.push(text);
    if (out.length >= FOLLOW_UP_MAX_COUNT) break;
  }
  return out;
}
