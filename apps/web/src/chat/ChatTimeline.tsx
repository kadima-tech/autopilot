import { ACTIVITY_WINDOW_STEP } from "../lib/activityWindow";
import { ActivityGroupRow } from "./entries/ActivityGroup";
import { TimelineRow } from "./entries/TimelineRow";
import type { ActivityItem } from "./timeline";

export interface ChatTimelineProps {
  /** The rendered window of condensed items, oldest first. */
  items: ActivityItem[];
  empty: boolean;
  /** Loaded items older than the window. */
  hiddenCount: number;
  hasOlder: boolean;
  loadingOlder: boolean;
  onRevealEarlier: () => void;
  /** Seq of the task row that reads as the opening user prompt. */
  promptSeq: number | null;
  answeredRuns: ReadonlySet<string>;
  expandedGroups: ReadonlySet<string>;
  onToggleGroup: (id: string) => void;
}

export function ChatTimeline({
  items,
  empty,
  hiddenCount,
  hasOlder,
  loadingOlder,
  onRevealEarlier,
  promptSeq,
  answeredRuns,
  expandedGroups,
  onToggleGroup,
}: ChatTimelineProps) {
  return (
    <div className="timeline">
      {(hiddenCount > 0 || hasOlder || loadingOlder) && (
        <EarlierButton hiddenCount={hiddenCount} loadingOlder={loadingOlder} onClick={onRevealEarlier} />
      )}
      {empty && <div className="hint">Waiting for the first event…</div>}
      {items.map((item) =>
        item.kind === "event" ? (
          <TimelineRow
            key={item.event.seq}
            event={item.event}
            asPrompt={item.event.seq === promptSeq}
            hasAnswer={
              item.event.type === "run.completed" && item.event.runId
                ? answeredRuns.has(item.event.runId)
                : false
            }
          />
        ) : (
          <ActivityGroupRow
            key={item.id}
            group={item}
            open={item.live || expandedGroups.has(item.id)}
            onToggle={() => (item.live ? undefined : onToggleGroup(item.id))}
          />
        ),
      )}
    </div>
  );
}

function EarlierButton({
  hiddenCount,
  loadingOlder,
  onClick,
}: {
  hiddenCount: number;
  loadingOlder: boolean;
  onClick: () => void;
}) {
  return (
    <button
      className="timeline-older"
      disabled={loadingOlder && hiddenCount === 0}
      onClick={onClick}
      title={
        hiddenCount > 0
          ? "Render the next older part of this transcript"
          : "Fetch the previous page of this workstream's event history"
      }
    >
      {hiddenCount > 0
        ? `Show ${Math.min(ACTIVITY_WINDOW_STEP, hiddenCount)} earlier`
        : loadingOlder
          ? "Loading earlier activity…"
          : "Load earlier activity"}
    </button>
  );
}
