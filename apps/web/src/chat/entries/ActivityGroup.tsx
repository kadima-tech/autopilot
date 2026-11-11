import type { StoredEvent } from "@autopilot/contracts";
import { MAX_VISIBLE_GROUP_EVENTS, hiddenActivityCount, tailWindow } from "../../lib/activityWindow";
import { latestThinkingLine } from "../../components/Markdown";
import * as I from "../../components/icons";
import {
  activityCount,
  countLabel,
  formatDuration,
  summarizeActivity,
  type ActivityGroup,
} from "../timeline";
import { TimelineRow } from "./TimelineRow";

export function ActivityGroupRow({
  group,
  open,
  onToggle,
}: {
  group: ActivityGroup;
  open: boolean;
  onToggle: () => void;
}) {
  const first = group.events[0];
  const last = group.events[group.events.length - 1];
  const span = formatDuration(first.createdAt, last.createdAt);
  const summary = group.live ? "" : summarizeActivity(group.events);
  const visibleEvents = tailWindow(group.events, MAX_VISIBLE_GROUP_EVENTS);
  const hiddenEvents = hiddenActivityCount(group.events.length, visibleEvents.length);

  return (
    <div className="activity-group" data-live={group.live ? "true" : "false"}>
      <button
        type="button"
        className="activity-summary"
        aria-expanded={open}
        title={open ? "Hide full activity" : "Show full activity"}
        onClick={onToggle}
      >
        <span className="activity-chev" data-open={open}>
          <I.IconChevronRight size={12} />
        </span>
        <span className="activity-glyph">
          {group.live ? (
            <span className="activity-running">
              <I.IconRunning size={13} />
            </span>
          ) : (
            <I.IconLayers size={13} />
          )}
        </span>
        <span className="activity-text">
          {group.live ? (
            <>
              <span className="activity-latest">{latestActivity(last)}</span>
              <span className="activity-meta">{countLabel(activityCount(group.events))}</span>
            </>
          ) : (
            <span className="activity-latest">{summary}</span>
          )}
        </span>
        <span className="activity-time">{span}</span>
      </button>

      {open && (
        <div className="activity-rows">
          {hiddenEvents > 0 && (
            <div className="hint">
              {hiddenEvents} earlier action{hiddenEvents === 1 ? "" : "s"} not shown to keep this run light.
            </div>
          )}
          {visibleEvents.map((event) => (
            <TimelineRow key={event.seq} event={event} />
          ))}
        </div>
      )}
    </div>
  );
}

/** One short label for the rolling line: the thing happening right now. */
export function latestActivity(event: StoredEvent): string {
  const payload = event.payload as Record<string, any>;

  switch (event.type) {
    case "tool.call": {
      const output = String(payload.output ?? "");
      const lines = output ? output.split("\n").length : 0;
      const suffix = lines ? ` · ${lines} lines` : "";
      return `${payload.ok === false ? "Failed " : ""}${String(payload.name ?? "tool")}${suffix}`;
    }
    case "run.progress":
      return String(payload.message ?? "Working");
    case "agent.thinking":
      return latestThinkingLine(String(payload.text ?? ""));
    case "file.changed":
      return `${String(payload.path ?? "file")} +${payload.additions ?? 0} −${payload.deletions ?? 0}`;
    case "git.commit":
      return `Committed ${String(payload.sha ?? "").slice(0, 7)} · ${String(payload.subject ?? "")}`;
    case "test.result":
      return `${String(payload.name ?? "tests")} ${String(payload.status ?? "")}`;
    default:
      return event.type;
  }
}
