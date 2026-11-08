import { useEffect, useRef, useState } from "react";
import { clampPaneWidth } from "../lib/paneLayout";

interface Props {
  value: number;
  min: number;
  max: number;
  defaultValue: number;
  onChange: (value: number) => void;
  label: string;
  /** Id of the pane this separator controls, for assistive technology. */
  controls?: string;
}

const STEP = 16;
const LARGE_STEP = 64;

/**
 * A vertical separator that resizes the pane to its left. Pointer drags and
 * arrow keys both funnel through one clamped value, so the stored layout can
 * never sit outside the range the current window allows.
 */
export function PaneResizer({ value, min, max, defaultValue, onChange, label, controls }: Props) {
  const [dragging, setDragging] = useState(false);
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(
    () => () => {
      cleanupRef.current?.();
    },
    [],
  );

  const commit = (next: number) => {
    onChange(Math.round(clampPaneWidth(next, min, max)));
  };

  const startDrag = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    cleanupRef.current?.();

    const handle = event.currentTarget;
    const pointerId = event.pointerId;
    const startX = event.clientX;
    const startValue = value;
    handle.focus();

    const move = (moveEvent: PointerEvent) => {
      if (moveEvent.pointerId !== pointerId) return;
      commit(startValue + moveEvent.clientX - startX);
    };

    const cleanup = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
      handle.removeEventListener("lostpointercapture", stop);
      document.body.classList.remove("resizing");
      try {
        if (handle.hasPointerCapture(pointerId)) handle.releasePointerCapture(pointerId);
      } catch {
        /* the capture may already have been released by the browser */
      }
      cleanupRef.current = null;
      setDragging(false);
    };

    const stop = (stopEvent: PointerEvent) => {
      if (stopEvent.pointerId !== pointerId) return;
      cleanup();
    };

    cleanupRef.current = cleanup;
    setDragging(true);
    document.body.classList.add("resizing");
    try {
      handle.setPointerCapture(pointerId);
    } catch {
      /* pointer capture is an optimisation; window listeners still work */
    }
    handle.addEventListener("lostpointercapture", stop);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
  };

  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const step = event.shiftKey ? LARGE_STEP : STEP;
    let next: number | null = null;
    if (event.key === "ArrowLeft") next = value - step;
    else if (event.key === "ArrowRight") next = value + step;
    else if (event.key === "Home") next = min;
    else if (event.key === "End") next = max;
    if (next === null) return;
    event.preventDefault();
    commit(next);
  };

  return (
    <div
      className="pane-resizer"
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      aria-controls={controls}
      aria-valuenow={Math.round(value)}
      aria-valuemin={Math.round(min)}
      aria-valuemax={Math.round(max)}
      aria-valuetext={`${Math.round(value)} pixels`}
      data-dragging={dragging}
      tabIndex={0}
      title="Drag to resize · double-click to reset"
      onPointerDown={startDrag}
      onKeyDown={onKeyDown}
      onDoubleClick={() => commit(defaultValue)}
    />
  );
}
