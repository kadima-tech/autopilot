import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ACTIVITY_WINDOW_STEP,
  MAX_VISIBLE_ACTIVITY,
  MIN_VISIBLE_ENTRIES,
  VISIBLE_TEXT_BUDGET,
  budgetedTailCount,
  hiddenActivityCount,
  tailWindow,
} from "../lib/activityWindow";

const noWeight = () => 0;

/**
 * Mounts only the newest slice of a long transcript: at most
 * `MAX_VISIBLE_ACTIVITY` rows, and fewer when their text would cost more than
 * `VISIBLE_TEXT_BUDGET` to render. Older items stay loaded and are revealed
 * on demand, one budgeted chunk at a time; `resetKey` returns to the default.
 */
export function useTimelineWindow<T>(items: T[], resetKey: unknown, weight: (item: T) => number = noWeight) {
  // Rows revealed beyond the default window, counted from its oldest row.
  const [revealed, setRevealed] = useState(0);

  useEffect(() => {
    setRevealed(0);
  }, [resetKey]);

  const base = useMemo(
    () => budgetedTailCount(items, MAX_VISIBLE_ACTIVITY, VISIBLE_TEXT_BUDGET, weight, MIN_VISIBLE_ENTRIES),
    [items, weight],
  );
  const size = Math.min(items.length, base + revealed);
  const visible = useMemo(() => tailWindow(items, size), [items, size]);
  const hidden = hiddenActivityCount(items.length, visible.length);
  const nextReveal = useMemo(
    () => (hidden > 0 ? budgetedTailCount(items, ACTIVITY_WINDOW_STEP, VISIBLE_TEXT_BUDGET, weight, 1, hidden) : 0),
    [items, hidden, weight],
  );

  const nextRef = useRef(nextReveal);
  nextRef.current = nextReveal;
  const showEarlier = useCallback(() => setRevealed((current) => current + nextRef.current), []);

  // A fetched page is revealed one budgeted chunk at a time like loaded rows,
  // so paging back through heavy messages cannot mount all of them at once.
  const [pageLanded, setPageLanded] = useState(false);
  if (pageLanded) {
    setPageLanded(false);
    if (nextReveal > 0) setRevealed((current) => current + nextReveal);
  }
  /** Called in the same update that adds a fetched page of older rows. */
  const widen = useCallback((_added: number) => setPageLanded(true), []);

  return { visible, hidden, nextReveal, showEarlier, widen };
}
