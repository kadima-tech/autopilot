import { memo } from "react";
import { MAX_VISIBLE_GROUP_EVENTS, hiddenActivityCount, tailWindow } from "../../lib/activityWindow";
import * as I from "../../components/icons";
import type { WebChatEntry } from "../source";
import { countLabel } from "../timeline";
import type { WidgetCtx, WidgetRegistry } from "../widgets/registry";
import { TimelineEntryRow } from "./EntryRow";

/**
 * One folded burst of agent work. Collapsed it is a single line: the latest
 * action while the turn runs, the summary once it is done. Expanded it shows
 * the newest of its entries as ordinary rows.
 */
export const ActivityGroupRow = memo(function ActivityGroupRow({
  entry,
  open,
  onToggle,
  registry,
  ctx,
}: {
  entry: WebChatEntry;
  open: boolean;
  onToggle: (key: string) => void;
  registry: WidgetRegistry;
  ctx: WidgetCtx;
}) {
  const activity = entry.activity!;
  const live = activity.live;
  const visible = tailWindow(activity.entries, MAX_VISIBLE_GROUP_EVENTS);
  const hidden = hiddenActivityCount(activity.entries.length, visible.length);

  return (
    <div className="activity-group" data-live={live ? "true" : "false"}>
      <button
        type="button"
        className="activity-summary"
        aria-expanded={open}
        title={open ? "Hide full activity" : "Show full activity"}
        onClick={() => (live ? undefined : onToggle(entry.key))}
      >
        <span className="activity-chev" data-open={open}>
          <I.IconChevronRight size={12} />
        </span>
        <span className="activity-glyph">
          {live ? (
            <span className="activity-running">
              <I.IconRunning size={13} />
            </span>
          ) : (
            <I.IconLayers size={13} />
          )}
        </span>
        <span className="activity-text">
          {live ? (
            <>
              <span className="activity-latest">{activity.latest}</span>
              <span className="activity-meta">{countLabel(activity.events)}</span>
            </>
          ) : (
            <span className="activity-latest">{activity.summary}</span>
          )}
        </span>
        <span className="activity-time">{activity.duration}</span>
      </button>

      {open && (
        <div className="activity-rows">
          {hidden > 0 && (
            <div className="hint">
              {hidden} earlier action{hidden === 1 ? "" : "s"} not shown to keep this run light.
            </div>
          )}
          {visible.map((item) => (
            <TimelineEntryRow key={item.key} entry={item} registry={registry} ctx={ctx} />
          ))}
        </div>
      )}
    </div>
  );
});
