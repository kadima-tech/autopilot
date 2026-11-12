import { memo, type ComponentType } from "react";
import type { ChatSurface } from "@autopilot/contracts";
import { Markdown } from "../../components/Markdown";
import type { WebChatEntry } from "../source";
import { clock } from "../timeline";
import { renderWidget, type WidgetCtx, type WidgetRegistry } from "../widgets/registry";
import { DesignAgentMessage } from "../widgets/DesignAgentMessage";
import { DesignBrief } from "../widgets/DesignBrief";
import { DesignGate } from "../widgets/DesignGate";
import { AgentMessage } from "./AgentMessage";
import { EventIcon } from "./EventIcon";
import { SystemNote } from "./SystemNote";
import { ThinkingText, systemLine } from "./renderEvent";
import { UserMessage } from "./UserMessage";

/**
 * Rows are memoised on their entry, registry and ctx. All three must be
 * referentially stable across renders (see `useStableEntries` and `Chat`), or
 * every row re-renders with each streamed event.
 */
export interface EntryRowProps {
  entry: WebChatEntry;
  registry: WidgetRegistry;
  ctx: WidgetCtx;
  surface: ChatSurface;
}

function timelineContent({ entry, registry, ctx }: Omit<EntryRowProps, "surface">) {
  if (entry.kind === "widget") return renderWidget(entry, registry, ctx);
  if (entry.kind === "thinking") return <ThinkingText text={entry.text ?? ""} />;
  if (entry.role === "user") return <UserMessage text={entry.text ?? ""} attachments={entry.attachments} />;
  if (entry.role === "agent") return <AgentMessage text={entry.text ?? ""} />;
  if (entry.payload && entry.eventType) return systemLine(entry.eventType, entry.payload);
  return (
    <SystemNote>
      <span>{entry.text}</span>
    </SystemNote>
  );
}

/** The workstream row: event icon gutter, content and a local clock. */
export const TimelineEntryRow = memo(function TimelineEntryRow(props: Omit<EntryRowProps, "surface"> & { surface?: ChatSurface }) {
  const { entry } = props;
  return (
    <div className={`tl-item${entry.role === "user" ? " tl-item-user" : ""}`}>
      <div className="tl-gutter">
        <EventIcon type={entry.eventType ?? ""} />
      </div>
      <div className="tl-content">{timelineContent(props)}</div>
      <span className="tl-time">{clock(entry.createdAt)}</span>
    </div>
  );
});

/** PM and breakout messages: user and agent bubbles, cards inline. */
export const PlanningEntryRow = memo(function PlanningEntryRow({ entry, registry, ctx, surface }: EntryRowProps) {
  if (entry.kind === "widget") return <>{renderWidget(entry, registry, ctx)}</>;
  if (entry.kind === "thinking") return <ThinkingText text={entry.text ?? ""} />;
  if (entry.role === "user") {
    return (
      <div className="planning-user-message">
        <Markdown text={entry.text ?? ""} />
      </div>
    );
  }
  return (
    <div className="planning-agent-message">
      <span className="planning-message-label">{surface === "breakout" ? "BREAKOUT AGENT" : "PROJECT MANAGER"}</span>
      <Markdown text={entry.text ?? ""} />
    </div>
  );
});

/** Design: the reviewer's messages, the agent's stage outputs and gate notes. */
export const DesignEntryRow = memo(function DesignEntryRow({ entry, registry, ctx }: EntryRowProps) {
  if (entry.kind === "widget") return <>{renderWidget(entry, registry, ctx)}</>;
  if (entry.kind === "thinking") return <ThinkingText text={entry.text ?? ""} />;
  if (entry.role === "user") return <DesignBrief data={{ kind: "message", body: entry.text ?? "" }} />;
  if (entry.role === "agent") return <DesignAgentMessage data={{ body: entry.text ?? "", stage: null }} ctx={ctx} />;
  return <DesignGate data={{ kind: "gate", body: entry.text ?? "" }} />;
});

export interface ChatPresentation {
  Row: ComponentType<EntryRowProps>;
  /** Class of the element wrapping the rows; null renders them straight into the scroll area. */
  wrapper: string | null;
}

export const PRESENTATIONS: Record<ChatSurface, ChatPresentation> = {
  workstream: { Row: TimelineEntryRow, wrapper: "timeline" },
  planning: { Row: PlanningEntryRow, wrapper: null },
  breakout: { Row: PlanningEntryRow, wrapper: null },
  design: { Row: DesignEntryRow, wrapper: null },
};
