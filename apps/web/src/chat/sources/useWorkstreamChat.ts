import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import {
  chatEntriesFromWorkstreamEvents,
  type ChatTurnState,
  type RunView,
  type StoredEvent,
} from "@autopilot/contracts";
import { postCommand } from "../../lib/api";
import { mergeWorkstreamEvents } from "../../lib/events";
import { eventLog } from "../../lib/store";
import { fetchWorkstreamEventPage, prependOlderEvents } from "../../lib/workstreamEvents";
import type { ComposerSendOptions, ComposerSendResult } from "../ChatComposer";
import type { ChatSource, WebChatEntry } from "../source";
import { useStableEntries } from "../stableEntries";

/** System lines keep their payload so the web can render the rich line (monospace branch, model…). */
export function withSystemPayloads(entries: WebChatEntry[], events: StoredEvent[]): WebChatEntry[] {
  let bySeq: Map<number, StoredEvent> | null = null;
  return entries.map((entry) => {
    if (entry.kind !== "text" || entry.role !== "system" || entry.seq === null) return entry;
    bySeq ??= new Map(events.map((event) => [event.seq, event]));
    const event = bySeq.get(entry.seq);
    return event ? { ...entry, payload: event.payload } : entry;
  });
}

function turnFromRun(run: RunView | null | undefined): ChatTurnState | null {
  if (!run) return null;
  const status = run.status === "leased" ? "running" : run.status;
  return {
    id: run.id,
    status: (["queued", "running", "completed", "failed", "cancelled", "pending_approval"].includes(status)
      ? status
      : "failed") as ChatTurnState["status"],
    adapter: run.adapter,
    model: run.model ?? "",
    error: run.error,
  };
}

/**
 * A workstream's chat: the newest page of its stored events plus whatever the
 * live stream holds for it, projected by the contracts workstream projection.
 * Older pages load on demand. The projection runs client-side because the live
 * tail arrives as raw events (`kind: "event"`).
 */
export function useWorkstreamChat({
  workstreamId,
  streaming,
  run,
}: {
  workstreamId: string | null;
  /** The workstream's run is queued or running, so its trailing activity burst is live. */
  streaming: boolean;
  run?: RunView | null;
}): { source: ChatSource; events: StoredEvent[] } {
  const allEvents = useSyncExternalStore(eventLog.subscribe, eventLog.getSnapshot);
  // The live log is a bounded global tail, so a quiet or older workstream can
  // fall out of it entirely. Load the newest page for the selected workstream
  // and keep older pages on the server until the user scrolls up for them.
  const [history, setHistory] = useState<StoredEvent[]>([]);
  const [hasOlder, setHasOlder] = useState(false);
  const [loading, setLoading] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [version, setVersion] = useState(0);
  const requestRef = useRef(0);
  const loadingOlderRef = useRef(false);
  const historyRef = useRef(history);
  historyRef.current = history;
  const hasOlderRef = useRef(hasOlder);
  hasOlderRef.current = hasOlder;

  const events = useMemo(
    () => mergeWorkstreamEvents(history, allEvents, workstreamId),
    [history, allEvents, workstreamId],
  );
  const projected = useMemo(
    () => withSystemPayloads(chatEntriesFromWorkstreamEvents(events, { live: streaming }), events),
    [events, streaming],
  );
  const entries = useStableEntries(projected, workstreamId);

  useEffect(() => {
    const requestId = ++requestRef.current;
    loadingOlderRef.current = false;
    setHistory([]);
    setHasOlder(false);
    setLoadingOlder(false);
    setError(null);
    if (!workstreamId) return;
    setLoading(true);

    fetchWorkstreamEventPage(workstreamId)
      .then((page) => {
        if (requestId !== requestRef.current) return;
        setHistory(page.events);
        setHasOlder(page.hasMore);
      })
      .catch((err) => {
        if (requestId !== requestRef.current) return;
        setHistory([]);
        setHasOlder(false);
        setError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (requestId !== requestRef.current) return;
        setLoading(false);
        setVersion((value) => value + 1);
      });

    return () => {
      if (requestRef.current === requestId) requestRef.current++;
    };
  }, [workstreamId]);

  const loadOlder = useCallback(
    (onPage?: (added: number) => void): Promise<boolean> | null => {
      if (!workstreamId || !hasOlderRef.current || loadingOlderRef.current) return null;
      const oldest = historyRef.current[0]?.seq;
      if (oldest === undefined) return null;

      const requestId = requestRef.current;
      loadingOlderRef.current = true;
      setLoadingOlder(true);

      return fetchWorkstreamEventPage(workstreamId, { before: oldest })
        .then((page) => {
          if (requestId !== requestRef.current) return true;
          setHistory((current) => prependOlderEvents(current, page.events));
          setHasOlder(page.hasMore);
          onPage?.(page.events.length);
          return true;
        })
        // Keep hasOlder so the button (or scrolling up again) can retry.
        .catch(() => false)
        .finally(() => {
          if (requestId !== requestRef.current) return;
          loadingOlderRef.current = false;
          setLoadingOlder(false);
          setVersion((value) => value + 1);
        });
    },
    [workstreamId],
  );

  const send = useCallback(
    async (text: string, { interrupt, attachments }: ComposerSendOptions): Promise<ComposerSendResult> => {
      if (!workstreamId) return { ok: false, error: "No workstream is selected." };
      const res = await postCommand("workstream.message", { workstreamId, text, attachments, interrupt });
      if (!res.ok) return { ok: false, error: res.error ?? "Could not send" };
      return {
        ok: true,
        note: res.result?.interrupted
          ? "Interrupting this turn — your message becomes the next one, and any work already done is kept."
          : res.result?.queued
            ? "Queued — the agent picks this up when the current turn ends."
            : res.result?.requiresApproval
              ? "Sent — this follow-up needs your approval before it starts."
              : null,
      };
    },
    [workstreamId],
  );

  const decide = useCallback(
    (approvalId: string, decision: string) =>
      postCommand("approval.resolve", { approvalId, decision: decision as "approved" | "denied" }),
    [],
  );

  const turn = useMemo(() => turnFromRun(run), [run]);
  const source = useMemo<ChatSource>(
    () => ({
      view: { entries, turn, hasOlder, loading, loadingOlder, error, version },
      send,
      decide,
      loadOlder,
    }),
    [entries, turn, hasOlder, loading, loadingOlder, error, version, send, decide, loadOlder],
  );
  return { source, events };
}
