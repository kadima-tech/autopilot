import { useCallback, useMemo, useRef, useState, type MutableRefObject, type ReactNode, type UIEvent } from "react";
import { ChatComposer, type ChatComposerProps, type ComposerSendOptions, type ComposerState } from "./ChatComposer";
import { ChatTimeline } from "./ChatTimeline";
import type { ChatClientSpec, ChatSource } from "./source";
import { entryTextWeight } from "./timeline";
import { useStickyScroll } from "./useStickyScroll";
import { useTimelineWindow } from "./useTimelineWindow";
import type { WidgetCtx, WidgetRegistry, WidgetTarget } from "./widgets/registry";

export type ChatComposerOptions = Omit<ChatComposerProps, "spec" | "state" | "onSend" | "onStop"> & {
  /** Defaults to running while the source's turn is queued or running. */
  state?: ComposerState;
};

export interface ChatProps {
  source: ChatSource;
  spec: ChatClientSpec;
  widgets: WidgetRegistry;
  /** Changing it starts a new chat: newest rows, default window, no scroll anchor. */
  resetKey: unknown;
  /** Above the transcript, inside the scroll area (banners, a welcome). */
  header?: ReactNode;
  /** After the transcript, inside the scroll area (progress, next actions). */
  footer?: ReactNode;
  /** Between the scroll area and the composer. */
  aside?: ReactNode;
  /** Inside the timeline while it has no entries. */
  emptyState?: ReactNode;
  /**
   * Replaces the transcript (another tab of the surface) while the chat stays
   * mounted, so the composer draft, loaded pages and expanded bursts survive.
   */
  body?: ReactNode;
  scroll?: { className?: string; label?: string; ref?: MutableRefObject<HTMLDivElement | null> };
  /** Null renders no composer (a read-only chat). */
  composer: ChatComposerOptions | null;
  /** Another action on the surface is in flight; widgets disable their buttons. */
  busy?: boolean;
  onOpen?: (target: WidgetTarget) => void;
  /** Scroll back to the newest row after a successful send. */
  pinOnSend?: boolean;
}

/**
 * One chat: the timeline of a source's entries rendered through a surface's
 * widget registry, and the composer that sends to that source. Rendered as a
 * fragment so it slots into the surface's own column layout.
 */
export function Chat({
  source,
  spec,
  widgets,
  resetKey,
  header,
  footer,
  aside,
  emptyState,
  body,
  scroll,
  composer,
  busy = false,
  onOpen,
  pinOnSend = false,
}: ChatProps) {
  const { view } = source;
  const entries = view.entries;
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set<string>());
  const timelineWindow = useTimelineWindow(entries, resetKey, entryTextWeight);
  const showingTranscript = body === undefined;
  const last = entries[entries.length - 1];
  const sticky = useStickyScroll({
    active: showingTranscript,
    resetKey,
    version: view.version,
    contentSize: `${entries.length}:${last?.key ?? ""}:${last?.activity?.entries.length ?? 0}:${last?.text?.length ?? 0}`,
    head: timelineWindow.visible[0]?.key ?? null,
  });

  const sourceRef = useRef(source);
  sourceRef.current = source;
  const openRef = useRef(onOpen);
  openRef.current = onOpen;
  const ctx = useMemo<WidgetCtx>(
    () => ({
      busy,
      decide: (targetId, decision, ids) => sourceRef.current.decide(targetId, decision, ids),
      open: (target) => openRef.current?.(target),
    }),
    [busy],
  );

  const toggle = useCallback((key: string) => {
    setExpanded((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  const { widen, showEarlier } = timelineWindow;
  const { anchorBeforePrepend, cancelAnchor } = sticky;
  const loadOlder = useCallback(() => {
    // The page lands outside the window; `widen` reveals its newest chunk.
    const pending = sourceRef.current.loadOlder(widen);
    if (!pending) return;
    anchorBeforePrepend();
    void pending.then((ok) => {
      if (!ok) cancelAnchor();
    });
  }, [widen, anchorBeforePrepend, cancelAnchor]);

  // Rows already loaded but outside the window come first, so the reader
  // keeps their place while older history is rendered in budgeted chunks.
  const revealEarlier = () => {
    if (timelineWindow.hidden > 0) {
      anchorBeforePrepend();
      showEarlier();
    } else loadOlder();
  };

  const onScroll = (event: UIEvent<HTMLDivElement>) => {
    if (sticky.trackScroll(event)) revealEarlier();
  };

  const externalRef = scroll?.ref;
  const setScrollNode = useCallback(
    (node: HTMLDivElement | null) => {
      sticky.scrollRef.current = node;
      if (externalRef) externalRef.current = node;
    },
    [sticky.scrollRef, externalRef],
  );

  const send = async (text: string, options: ComposerSendOptions) => {
    const result = await sourceRef.current.send(text, options);
    if (result.ok && pinOnSend) sticky.pin();
    return result;
  };

  let composerElement: ReactNode = null;
  if (composer) {
    const { state, ...rest } = composer;
    const running = view.turn?.status === "running" || view.turn?.status === "queued";
    composerElement = (
      <ChatComposer
        {...rest}
        spec={spec.composer}
        state={state ?? { phase: running ? "running" : "idle" }}
        onSend={send}
        onStop={spec.composer.stop && source.stop ? source.stop : undefined}
      />
    );
  }

  return (
    <>
      <div ref={setScrollNode} className={scroll?.className} aria-label={scroll?.label} onScroll={onScroll}>
        {header}
        {showingTranscript ? (
          <>
            <ChatTimeline
              surface={spec.surface}
              entries={timelineWindow.visible}
              emptyState={emptyState}
              hiddenCount={timelineWindow.hidden}
              revealCount={timelineWindow.nextReveal}
              hasOlder={view.hasOlder}
              loadingOlder={view.loadingOlder}
              onRevealEarlier={revealEarlier}
              expanded={expanded}
              onToggle={toggle}
              registry={widgets}
              ctx={ctx}
            />
            {footer}
          </>
        ) : (
          body
        )}
      </div>
      {aside}
      {composerElement}
    </>
  );
}
