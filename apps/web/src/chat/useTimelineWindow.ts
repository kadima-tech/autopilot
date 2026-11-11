import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ACTIVITY_WINDOW_STEP,
  MAX_VISIBLE_ACTIVITY,
  hiddenActivityCount,
  tailWindow,
} from "../lib/activityWindow";

/**
 * Mounts only the newest slice of a long transcript. Older items stay loaded
 * and are revealed on demand; `resetKey` returns to the default window.
 */
export function useTimelineWindow<T>(items: T[], resetKey: unknown) {
  const [limit, setLimit] = useState(MAX_VISIBLE_ACTIVITY);

  useEffect(() => {
    setLimit(MAX_VISIBLE_ACTIVITY);
  }, [resetKey]);

  const visible = useMemo(() => tailWindow(items, limit), [items, limit]);
  const hidden = hiddenActivityCount(items.length, visible.length);

  const showEarlier = useCallback(() => setLimit((current) => current + ACTIVITY_WINDOW_STEP), []);
  /** Widens by exactly what a fetched page added, so it is not hidden behind the cap. */
  const widen = useCallback((count: number) => setLimit((current) => current + count), []);

  return { visible, hidden, showEarlier, widen };
}
