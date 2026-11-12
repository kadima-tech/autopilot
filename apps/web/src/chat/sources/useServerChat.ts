import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ChatEntry, ChatRef, ChatTurnState } from "@autopilot/contracts";
import { fetchChatPage, mergeChatPages, oldestSeq } from "../../lib/chat";
import { store } from "../../lib/store";
import type { ChatSourceView } from "../source";
import { useStableEntries } from "../stableEntries";

/** Coalesces a burst of streamed rows into one page read. */
const LIVE_REFRESH_MS = 150;

const NO_ENTRIES: ChatEntry[] = [];

/**
 * A chat whose entries the server projects (`GET /api/chat/:surface/:id`):
 * the newest page, older pages on demand, and a refetch of the newest page
 * whenever its rows stream in (`kind: "chat"`) or `refreshKey` changes (the
 * surface's own hint, e.g. an action was applied).
 *
 * `fallback` renders until the first page lands, or when it cannot be read.
 */
export function useServerChat(
  ref: ChatRef | null,
  { refreshKey, fallback = NO_ENTRIES }: { refreshKey?: unknown; fallback?: ChatEntry[] } = {},
) {
  const refKey = ref ? `${ref.surface}:${ref.id}` : null;
  const [latest, setLatest] = useState<ChatEntry[] | null>(null);
  const [turn, setTurn] = useState<ChatTurnState | null>(null);
  const [older, setOlder] = useState<ChatEntry[]>([]);
  const [hasOlder, setHasOlder] = useState(false);
  const [loading, setLoading] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [version, setVersion] = useState(0);

  const refRef = useRef(ref);
  refRef.current = ref;
  const generation = useRef(0);
  const inFlight = useRef(false);
  const again = useRef(false);
  const olderRef = useRef(older);
  olderRef.current = older;
  const latestRef = useRef(latest);
  latestRef.current = latest;
  const hasOlderRef = useRef(hasOlder);
  hasOlderRef.current = hasOlder;
  const loadingOlderRef = useRef(false);

  const refresh = useCallback(async (): Promise<void> => {
    const current = refRef.current;
    if (!current) return;
    if (inFlight.current) {
      again.current = true;
      return;
    }
    const run = generation.current;
    inFlight.current = true;
    try {
      const page = await fetchChatPage(current);
      if (run !== generation.current) return;
      setLatest(page.entries);
      setTurn(page.turn);
      setError(null);
      if (olderRef.current.length === 0) setHasOlder(page.hasOlder);
    } catch (err) {
      if (run !== generation.current) return;
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (run === generation.current) {
        inFlight.current = false;
        setLoading(false);
        if (again.current) {
          again.current = false;
          void refresh();
        }
      }
    }
  }, []);

  useEffect(() => {
    generation.current += 1;
    inFlight.current = false;
    again.current = false;
    loadingOlderRef.current = false;
    setLatest(null);
    setTurn(null);
    setOlder([]);
    setHasOlder(false);
    setLoadingOlder(false);
    setError(null);
    if (!refRef.current) return;
    setLoading(true);
    void refresh();
  }, [refKey, refresh]);

  useEffect(() => {
    if (refRef.current && latestRef.current !== null) void refresh();
  }, [refreshKey, refresh]);

  useEffect(() => {
    const current = refRef.current;
    if (!current) return;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const unsubscribe = store.subscribeChat(current, () => {
      if (timer) return;
      timer = setTimeout(() => {
        timer = null;
        void refresh();
      }, LIVE_REFRESH_MS);
    });
    return () => {
      unsubscribe();
      if (timer) clearTimeout(timer);
    };
  }, [refKey, refresh]);

  const loadOlder = useCallback((onPage?: (added: number) => void): Promise<boolean> | null => {
    const current = refRef.current;
    if (!current || !hasOlderRef.current || loadingOlderRef.current) return null;
    const before = oldestSeq([...olderRef.current, ...(latestRef.current ?? [])]);
    if (before === undefined) return null;
    const run = generation.current;
    loadingOlderRef.current = true;
    setLoadingOlder(true);
    return fetchChatPage(current, before)
      .then((page) => {
        if (run !== generation.current) return true;
        const fresh = page.entries.filter((entry) => entry.seq !== null && entry.seq < before);
        setOlder((list) => [...fresh, ...list]);
        // A page that shows nothing older cannot move the cursor; stop rather than refetch it forever.
        setHasOlder(page.hasOlder && fresh.length > 0);
        onPage?.(fresh.length);
        return true;
      })
      .catch(() => false)
      .finally(() => {
        if (run !== generation.current) return;
        loadingOlderRef.current = false;
        setLoadingOlder(false);
        setVersion((value) => value + 1);
      });
  }, []);

  const merged = useMemo(() => (latest === null ? fallback : mergeChatPages(older, latest)), [latest, older, fallback]);
  const entries = useStableEntries(merged, refKey);
  const view: ChatSourceView = useMemo(
    () => ({ entries, turn, hasOlder, loading, loadingOlder, error, version }),
    [entries, turn, hasOlder, loading, loadingOlder, error, version],
  );
  return { view, refresh, loadOlder };
}
