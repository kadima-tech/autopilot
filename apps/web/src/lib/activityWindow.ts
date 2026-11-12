/**
 * The activity timeline is a live transcript, so it can be much larger than
 * what a person can see. Rendering every row is what turns a long run into a
 * large React tree and, with screenshots, a large decoded-image cache. These
 * constants define the default window; older rows stay loaded and are revealed
 * on demand rather than all at once.
 */
export const MAX_VISIBLE_ACTIVITY = 600;
export const ACTIVITY_WINDOW_STEP = 300;

/**
 * Rows are not equally expensive: a PM answer with a large Markdown table is
 * thousands of DOM nodes, so a count cap alone can still block the main thread
 * for seconds. The default window and each reveal also stop once their text
 * reaches this many characters, keeping at least `MIN_VISIBLE_ENTRIES` rows.
 */
export const VISIBLE_TEXT_BUDGET = 60_000;
export const MIN_VISIBLE_ENTRIES = 6;

/** An expanded activity group is capped too: one quiet run can contain thousands of tool calls. */
export const MAX_VISIBLE_GROUP_EVENTS = 200;

/** The newest `limit` items, without copying when the list already fits. */
export function tailWindow<T>(items: T[], limit: number): T[] {
  const size = Math.max(0, Math.floor(limit));
  return items.length > size ? items.slice(-size) : items;
}

/** How many timeline items are older than the current window. */
export function hiddenActivityCount(total: number, visible: number): number {
  return Math.max(0, total - Math.max(0, visible));
}

/**
 * How many of the newest items before `end` fit the window: at most `limit`,
 * stopping before the item whose weight would push the total past `budget`,
 * but never fewer than `min`.
 */
export function budgetedTailCount<T>(
  items: readonly T[],
  limit: number,
  budget: number,
  weight: (item: T) => number,
  min = 1,
  end = items.length,
): number {
  let count = 0;
  let spent = 0;
  for (let index = Math.min(end, items.length) - 1; index >= 0 && count < limit; index -= 1) {
    spent += weight(items[index]!);
    if (count >= min && spent > budget) break;
    count += 1;
  }
  return count;
}
