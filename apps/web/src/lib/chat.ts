import type { ChatEntry, ChatRef, ChatTurnState } from "@autopilot/contracts";

/** One page of `GET /api/chat/:surface/:id`, projected on the server. */
export interface ChatPage {
  entries: ChatEntry[];
  turn: ChatTurnState | null;
  hasOlder: boolean;
}

/**
 * Stored rows per page. Planning and design pages hold the raw agent stream
 * (thinking, tool calls), so a page of rows shows far fewer entries than rows.
 */
export const CHAT_PAGE_ROWS = 1000;

export function chatPageUrl(ref: ChatRef, before?: number): string {
  const params = new URLSearchParams({ limit: String(CHAT_PAGE_ROWS) });
  if (before !== undefined) params.set("before", String(before));
  return `/api/chat/${ref.surface}/${encodeURIComponent(ref.id)}?${params.toString()}`;
}

export async function fetchChatPage(ref: ChatRef, before?: number, signal?: AbortSignal): Promise<ChatPage> {
  const res = await fetch(chatPageUrl(ref, before), signal ? { signal } : undefined);
  const json = (await res.json().catch(() => ({}))) as Record<string, unknown>;
  if (!res.ok) throw new Error(typeof json.error === "string" ? json.error : `Could not load the conversation (HTTP ${res.status})`);
  return {
    entries: Array.isArray(json.entries) ? (json.entries as ChatEntry[]) : [],
    turn: (json.turn as ChatTurnState | null | undefined) ?? null,
    hasOlder: json.hasOlder === true,
  };
}

/** The oldest stored row a list of entries shows, which is the `before` cursor of the next older page. */
export function oldestSeq(entries: ChatEntry[]): number | undefined {
  let oldest: number | undefined;
  for (const entry of entries) {
    if (entry.seq !== null && (oldest === undefined || entry.seq < oldest)) oldest = entry.seq;
  }
  return oldest;
}

/**
 * Older pages followed by a freshly fetched newest page. Older entries the
 * newest page now also covers are dropped, so a refetch never repeats a row.
 */
export function mergeChatPages(older: ChatEntry[], latest: ChatEntry[]): ChatEntry[] {
  if (older.length === 0) return latest;
  const boundary = oldestSeq(latest);
  const keys = new Set(latest.map((entry) => entry.key));
  const kept = older.filter((entry) => !keys.has(entry.key) && (boundary === undefined || (entry.seq !== null && entry.seq < boundary)));
  return kept.length ? [...kept, ...latest] : latest;
}
