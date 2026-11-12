import { memo } from "react";
import type { StoredEvent } from "@autopilot/contracts";
import { clock } from "../timeline";
import { INERT_WIDGET_CTX, type WidgetCtx } from "../widgets/registry";
import { EventIcon } from "./EventIcon";
import { renderEvent } from "./renderEvent";

/**
 * One immutable event row. Memoising it is what keeps typing cheap: a new
 * event only renders itself, and the composer's local state never walks the
 * whole transcript.
 */
export const TimelineRow = memo(function TimelineRow({
  event,
  hasAnswer = false,
  asPrompt = false,
  widgetCtx = INERT_WIDGET_CTX,
}: {
  event: StoredEvent;
  hasAnswer?: boolean;
  /** The task's opening objective, shown as the first user message. */
  asPrompt?: boolean;
  /** Must be referentially stable, or every row re-renders with the composer. */
  widgetCtx?: WidgetCtx;
}) {
  const isUserPrompt = event.type === "user.message" || asPrompt;
  return (
    <div className={`tl-item${isUserPrompt ? " tl-item-user" : ""}`}>
      <div className="tl-gutter">
        <EventIcon type={event.type} />
      </div>
      <div className="tl-content">{renderEvent(event, hasAnswer, asPrompt, widgetCtx)}</div>
      <span className="tl-time">{clock(event.createdAt)}</span>
    </div>
  );
});
