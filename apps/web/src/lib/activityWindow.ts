/**
 * The activity timeline is a live transcript, so it can be much larger than
 * what a person can see. Rendering every row is what turns a long run into a
 * large React tree and, with screenshots, a large decoded-image cache. These
 * constants define the default window; older rows stay loaded and are revealed
 * on demand rather than all at once.
 */
export const MAX_VISIBLE_ACTIVITY = 600;
export const ACTIVITY_WINDOW_STEP = 300;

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
