import type { ReactNode } from "react";
import type { ChatSurface } from "@autopilot/contracts";
import { ACTIVITY_WINDOW_STEP } from "../lib/activityWindow";
import { ActivityGroupRow } from "./entries/ActivityGroup";
import { PRESENTATIONS } from "./entries/EntryRow";
import type { WebChatEntry } from "./source";
import type { WidgetCtx, WidgetRegistry } from "./widgets/registry";

export interface ChatTimelineProps {
  surface: ChatSurface;
  /** The rendered window of entries, oldest first. */
  entries: WebChatEntry[];
  /** Shown inside the timeline while it has no entries. */
  emptyState?: ReactNode;
  /** Loaded entries older than the window. */
  hiddenCount: number;
  /** How many of them the next reveal shows; defaults to one step. */
  revealCount?: number;
  hasOlder: boolean;
  loadingOlder: boolean;
  onRevealEarlier: () => void;
  expanded: ReadonlySet<string>;
  onToggle: (key: string) => void;
  registry: WidgetRegistry;
  ctx: WidgetCtx;
}

const OLDER_LABELS: Record<"workstream" | "messages", { load: string; loading: string; title: string }> = {
  workstream: {
    load: "Load earlier activity",
    loading: "Loading earlier activity…",
    title: "Fetch the previous page of this workstream's event history",
  },
  messages: {
    load: "Earlier messages",
    loading: "Loading earlier messages…",
    title: "Fetch the previous page of this conversation",
  },
};

export function ChatTimeline({
  surface,
  entries,
  emptyState,
  hiddenCount,
  revealCount = Math.min(ACTIVITY_WINDOW_STEP, hiddenCount),
  hasOlder,
  loadingOlder,
  onRevealEarlier,
  expanded,
  onToggle,
  registry,
  ctx,
}: ChatTimelineProps) {
  const { Row, wrapper } = PRESENTATIONS[surface];
  const rows = (
    <>
      {(hiddenCount > 0 || hasOlder || loadingOlder) && (
        <EarlierButton
          hiddenCount={hiddenCount}
          revealCount={revealCount}
          loadingOlder={loadingOlder}
          labels={OLDER_LABELS[surface === "workstream" ? "workstream" : "messages"]}
          onClick={onRevealEarlier}
        />
      )}
      {entries.length === 0 && emptyState}
      {entries.map((entry) =>
        entry.kind === "activity" && entry.activity ? (
          <ActivityGroupRow
            key={entry.key}
            entry={entry}
            open={entry.activity.live || expanded.has(entry.key)}
            onToggle={onToggle}
            registry={registry}
            ctx={ctx}
          />
        ) : (
          <Row key={entry.key} entry={entry} registry={registry} ctx={ctx} surface={surface} />
        ),
      )}
    </>
  );
  return wrapper ? <div className={wrapper}>{rows}</div> : rows;
}

function EarlierButton({
  hiddenCount,
  revealCount,
  loadingOlder,
  labels,
  onClick,
}: {
  hiddenCount: number;
  revealCount: number;
  loadingOlder: boolean;
  labels: { load: string; loading: string; title: string };
  onClick: () => void;
}) {
  return (
    <button
      className="timeline-older"
      disabled={loadingOlder && hiddenCount === 0}
      onClick={onClick}
      title={hiddenCount > 0 ? "Render the next older part of this transcript" : labels.title}
    >
      {hiddenCount > 0
        ? `Show ${revealCount} earlier`
        : loadingOlder
          ? labels.loading
          : labels.load}
    </button>
  );
}
