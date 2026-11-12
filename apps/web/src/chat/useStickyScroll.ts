import { useCallback, useEffect, useLayoutEffect, useRef, type UIEvent } from "react";

export interface ScrollMetrics {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

export interface ScrollAnchor {
  height: number;
  top: number;
}

const STICK_DISTANCE_PX = 48;
const LOAD_OLDER_DISTANCE_PX = 64;

export function isPinnedToBottom(metrics: ScrollMetrics): boolean {
  const distanceFromBottom = metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight;
  return distanceFromBottom <= STICK_DISTANCE_PX;
}

export function reachedTop(metrics: ScrollMetrics): boolean {
  // A short panel has no scrollbar; the explicit button is the only way to
  // ask for older events there.
  if (metrics.scrollHeight <= metrics.clientHeight + 1) return false;
  return metrics.scrollTop <= LOAD_OLDER_DISTANCE_PX;
}

/** Keeps the rows the reader was looking at in place after older rows are prepended. */
export function anchoredScrollTop(anchor: ScrollAnchor, scrollHeight: number): number {
  return anchor.top + Math.max(0, scrollHeight - anchor.height);
}

/**
 * Stick-to-bottom scrolling for a live transcript.
 *
 * Changing `resetKey` (or becoming `active`) starts at the newest row. While
 * the reader is scrolled up, new rows must not yank the viewport back down.
 * `version` changes when a page of older rows lands, which is when an anchor
 * taken by `anchorBeforePrepend` is applied.
 */
export function useStickyScroll({
  active,
  resetKey,
  version,
  contentSize,
  head = null,
}: {
  active: boolean;
  resetKey: unknown;
  version: number;
  /** Any value that changes when rows are added or the newest row grows. */
  contentSize: unknown;
  /** The oldest rendered row; revealing earlier rows changes it without a new page. */
  head?: string | null;
}) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef(true);
  const scrollToBottomRef = useRef(true);
  const anchorRef = useRef<(ScrollAnchor & { node: HTMLDivElement; version: number; head: string | null }) | null>(null);
  const headRef = useRef(head);
  headRef.current = head;

  const anchorBeforePrepend = useCallback(() => {
    const node = scrollRef.current;
    if (node) anchorRef.current = { node, height: node.scrollHeight, top: node.scrollTop, version, head: headRef.current };
  }, [version]);

  const cancelAnchor = useCallback(() => {
    anchorRef.current = null;
  }, []);

  useEffect(() => {
    if (!active) return;
    stickToBottomRef.current = true;
    scrollToBottomRef.current = true;
    anchorRef.current = null;
  }, [resetKey, active]);

  useLayoutEffect(() => {
    const node = scrollRef.current;
    if (!node || !active) return;
    const anchor = anchorRef.current;
    if (anchor && anchor.node === node && (anchor.version !== version || anchor.head !== head)) {
      node.scrollTop = anchoredScrollTop(anchor, node.scrollHeight);
      anchorRef.current = null;
      return;
    }
    if (scrollToBottomRef.current || stickToBottomRef.current) {
      node.scrollTop = node.scrollHeight;
      scrollToBottomRef.current = false;
    }
  }, [version, contentSize, active, resetKey, head]);

  /** Records whether the reader is pinned; true means older rows should load. */
  const trackScroll = (event: UIEvent<HTMLDivElement>): boolean => {
    if (!active) return false;
    const node = event.currentTarget;
    stickToBottomRef.current = isPinnedToBottom(node);
    return reachedTop(node);
  };

  /** Follows the newest row again from the next content change, e.g. after the reader sends. */
  const pin = useCallback(() => {
    stickToBottomRef.current = true;
    scrollToBottomRef.current = true;
  }, []);

  return { scrollRef, trackScroll, anchorBeforePrepend, cancelAnchor, pin };
}
