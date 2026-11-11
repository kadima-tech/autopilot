import { useState } from "react";
import type { StoredEvent } from "@autopilot/contracts";
import { Markdown, latestThinkingLine } from "../../components/Markdown";
import * as I from "../../components/icons";
import { clock } from "../timeline";

/**
 * Reasoning is scratchpad context, not the answer. It stays collapsed to its
 * latest line by default and expands in place; consecutive thinking events
 * share one block so a streamed chain does not flood the timeline.
 */
export function ThinkingBlock({ events }: { events: StoredEvent[] }) {
  const [open, setOpen] = useState(false);
  const text = events
    .map((event) => String((event.payload as Record<string, unknown>).text ?? ""))
    .filter((part) => part.trim())
    .join("\n");
  const latest = latestThinkingLine(text);
  const last = events[events.length - 1];

  return (
    <div className="tl-item thinking-item">
      <div className="tl-gutter">
        <I.IconSparkles size={14} />
      </div>
      <div className="tl-content">
        <div className="thinking">
          <button
            type="button"
            className="thinking-head"
            data-open={open}
            aria-expanded={open}
            title={open ? "Collapse thinking" : "Expand thinking"}
            onClick={() => setOpen((value) => !value)}
          >
            <I.IconChevronRight size={12} className="thinking-chevron" />
            <span className="thinking-label">Thinking</span>
            <span className="thinking-latest">{latest || "Reasoning…"}</span>
            {events.length > 1 && <span className="thinking-count">{events.length}</span>}
          </button>
          {open && (
            <div className="thinking-body">
              <Markdown text={text} />
            </div>
          )}
        </div>
      </div>
      <span className="tl-time">{last ? clock(last.createdAt) : ""}</span>
    </div>
  );
}
