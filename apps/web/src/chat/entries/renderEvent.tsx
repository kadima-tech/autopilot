import { chatRowFromStoredEvent, workstreamProjection, type ChatEntry, type StoredEvent } from "@autopilot/contracts";
import { Markdown } from "../../components/Markdown";
import { taskPromptText } from "../timeline";
import { INERT_WIDGET_CTX, renderWidget, type WidgetCtx } from "../widgets/registry";
import { engineeringWidgets } from "../widgets/sets";
import { AgentMessage } from "./AgentMessage";
import { SystemNote } from "./SystemNote";
import { UserMessage } from "./UserMessage";

const NO_ANSWERS = new Set<string>();

/** The widget entry the workstream projection makes of this event, if it makes one. */
function widgetEntry(event: StoredEvent, hasAnswer: boolean): ChatEntry | null {
  const answeredTurns = hasAnswer && event.runId ? new Set([event.runId]) : NO_ANSWERS;
  const [entry] = workstreamProjection.entries(chatRowFromStoredEvent(event), {
    firstTaskSeq: null,
    answeredTurns,
  });
  return entry?.kind === "widget" ? entry : null;
}

export function renderEvent(event: StoredEvent, hasAnswer = false, asPrompt = false, ctx: WidgetCtx = INERT_WIDGET_CTX) {
  const widget = widgetEntry(event, hasAnswer);
  if (widget) return renderWidget(widget, engineeringWidgets, ctx);
  const p = event.payload as Record<string, any>;

  switch (event.type) {
    case "task.created": {
      // The opening objective is the first thing in the session, so it reads as
      // the user's prompt. Continuation tasks are already covered by the
      // user.message that triggered them.
      const prompt = taskPromptText(p);
      if (asPrompt && prompt) {
        return <UserMessage text={prompt} attachments={p.attachments} />;
      }
      return systemLine(event.type, p);
    }
    case "agent.message":
      return <AgentMessage text={String(p.text ?? "")} />;
    case "agent.thinking":
      return <ThinkingText text={String(p.text ?? "")} />;
    case "user.message":
      return <UserMessage text={String(p.text ?? "")} attachments={p.attachments} />;
    default:
      return systemLine(event.type, p);
  }
}

/** Reasoning shown on its own: inside an expanded activity burst, or an event that was never folded. */
export function ThinkingText({ text }: { text: string }) {
  return (
    <div className="msg thinking-fallback">
      <Markdown text={text} />
    </div>
  );
}

/** The status line of a lifecycle, routing or other non-conversational event. */
export function systemLine(type: string, p: Record<string, any>) {
  switch (type) {
    case "workstream.created":
      return (
        <SystemNote>
          <span>
            Workstream created on <span className="mono">{p.branch}</span>
          </span>
        </SystemNote>
      );
    case "workstream.imported":
      return (
        <SystemNote>
          <span>
            Imported from <span className="mono">{String(p.source)}</span> workspace{" "}
            <span className="mono">{String(p.workspaceName || p.workspaceId)}</span> on{" "}
            <span className="mono">{String(p.branch)}</span>
            {p.state ? <span style={{ color: "var(--faint)" }}> · state: {String(p.state)}</span> : null}
          </span>
        </SystemNote>
      );
    case "task.created":
      return (
        <SystemNote>
          <span>
            Task created <span style={{ color: "var(--faint)" }}>· {p.risk} risk</span>
          </span>
        </SystemNote>
      );
    case "routing.decided": {
      const reason =
        typeof p.modelReason === "string" && p.modelReason
          ? p.modelReason
          : Array.isArray(p.reasons)
            ? p.reasons.filter((item): item is string => typeof item === "string" && Boolean(item)).join(" · ")
            : "";
      return (
        <SystemNote>
          <span>
            Routed to <span className="mono">{p.adapter}</span> / <span className="mono">{p.model}</span>
            {reason ? <span style={{ color: "var(--faint)" }}> — {reason}</span> : null}
            {p.fallback === true ? <span style={{ color: "var(--warning, var(--faint))" }}> · fallback</span> : null}
          </span>
        </SystemNote>
      );
    }
    case "run.queued":
      return (
        <SystemNote>
          <span>Run queued (attempt {p.attempt})</span>
        </SystemNote>
      );
    case "run.leased":
      return (
        <SystemNote>
          <span>
            Leased to <span className="mono">{p.runtimeId}</span> · epoch {p.epoch}
          </span>
        </SystemNote>
      );
    case "run.started":
      return (
        <SystemNote>
          <span>Run started</span>
        </SystemNote>
      );
    case "attention.resolved":
      return (
        <SystemNote>
          <span style={{ color: "var(--faint)" }}>Attention resolved · {p.dedupeKey}</span>
        </SystemNote>
      );
    case "workstream.integrated":
      return (
        <SystemNote>
          <span style={{ color: "var(--green)" }}>
            Merged into <span className="mono">{p.branch}</span>
          </span>
        </SystemNote>
      );
    case "workstream.archived":
      return (
        <SystemNote>
          <span style={{ color: "var(--faint)" }}>Archived · hidden from the lists (branch kept)</span>
        </SystemNote>
      );
    case "workstream.unarchived":
      return (
        <SystemNote>
          <span>Restored to the lists</span>
        </SystemNote>
      );
    default:
      return (
        <SystemNote>
          <span className="mono">{type}</span>
        </SystemNote>
      );
  }
}
