import { useRef } from "react";
import type { WebChatEntry } from "./source";

function equal(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let index = 0; index < a.length; index += 1) if (!equal(a[index], b[index])) return false;
    return true;
  }
  if (Array.isArray(b)) return false;
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  const keys = Object.keys(left);
  if (keys.length !== Object.keys(right).length) return false;
  for (const key of keys) {
    if (!Object.prototype.hasOwnProperty.call(right, key) || !equal(left[key], right[key])) return false;
  }
  return true;
}

function reuse(previous: WebChatEntry | undefined, next: WebChatEntry): WebChatEntry {
  if (!previous) return next;
  let candidate = next;
  if (next.activity && previous.activity) {
    const entries = reuseEntries(previous.activity.entries, next.activity.entries);
    if (entries !== next.activity.entries) candidate = { ...next, activity: { ...next.activity, entries } };
  }
  return equal(previous, candidate) ? previous : candidate;
}

/**
 * Keeps the previous object for every entry that did not change.
 *
 * A projection builds new entries on every event, so rows memoised on their
 * entry would all re-render per streamed event. Reusing unchanged entries (and
 * the previous array when nothing changed) limits a new event to the rows it
 * touched: usually the new row, or the live activity burst it joined.
 */
export function reuseEntries<T extends WebChatEntry>(previous: readonly T[], next: T[]): T[] {
  if (previous.length === 0) return next;
  const byKey = new Map<string, T>();
  for (const entry of previous) byKey.set(entry.key, entry);
  let unchanged = previous.length === next.length;
  const out = next.map((entry, index) => {
    const kept = reuse(byKey.get(entry.key), entry) as T;
    if (kept !== previous[index]) unchanged = false;
    return kept;
  });
  return unchanged ? (previous as T[]) : out;
}

/** `reuseEntries` against the previous render's result; `resetKey` drops it when the chat changes. */
export function useStableEntries<T extends WebChatEntry>(entries: T[], resetKey: unknown): T[] {
  const ref = useRef<{ key: unknown; input: T[] | null; output: T[] }>({ key: resetKey, input: null, output: [] });
  if (ref.current.key !== resetKey) ref.current = { key: resetKey, input: null, output: [] };
  if (ref.current.input !== entries) {
    ref.current.output = reuseEntries(ref.current.output, entries);
    ref.current.input = entries;
  }
  return ref.current.output;
}
