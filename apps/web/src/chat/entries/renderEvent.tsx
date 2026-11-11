import { parseImageOutput, type StoredEvent } from "@autopilot/contracts";
import { ImageGallery } from "../../components/ImageGallery";
import { Markdown } from "../../components/Markdown";
import { RunCompletedEvent } from "../../components/RunCompleted";
import * as I from "../../components/icons";
import { taskPromptText } from "../timeline";
import { AgentMessage } from "./AgentMessage";
import { SystemNote } from "./SystemNote";
import { UserMessage } from "./UserMessage";

export function renderEvent(event: StoredEvent, hasAnswer = false, asPrompt = false) {
  const p = event.payload as Record<string, any>;

  switch (event.type) {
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
    case "task.created": {
      // The opening objective is the first thing in the session, so it reads as
      // the user's prompt. Continuation tasks are already covered by the
      // user.message that triggered them.
      const prompt = taskPromptText(p);
      if (asPrompt && prompt) {
        return <UserMessage text={prompt} attachments={p.attachments} />;
      }
      return (
        <SystemNote>
          <span>
            Task created <span style={{ color: "var(--faint)" }}>· {p.risk} risk</span>
          </span>
        </SystemNote>
      );
    }
    case "routing.decided":
      return (
        <SystemNote>
          <span>
            Routed to <span className="mono">{p.adapter}</span> / <span className="mono">{p.model}</span>
          </span>
        </SystemNote>
      );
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
    case "run.progress":
      return (
        <div className="progress-line">
          <span>{p.message}</span>
          {typeof p.step === "number" && typeof p.total === "number" && (
            <>
              <span className="progress-bar">
                <span style={{ width: `${Math.min(100, (p.step / p.total) * 100)}%` }} />
              </span>
              <span className="mono">
                {p.step}/{p.total}
              </span>
            </>
          )}
        </div>
      );
    case "agent.message":
      return <AgentMessage text={String(p.text ?? "")} />;
    case "agent.thinking":
      // Thinking is normally grouped before it reaches here; this keeps a
      // malformed or ungrouped event readable rather than dropping it.
      return (
        <div className="msg thinking-fallback">
          <Markdown text={String(p.text ?? "")} />
        </div>
      );
    case "agent.image": {
      const image = parseImageOutput(p.image);
      // A published image is user-facing output, not part of the rolling
      // activity burst, so it always gets its own row.
      return image ? (
        <div className="event-image">
          <ImageGallery images={[image]} compact />
        </div>
      ) : (
        <SystemNote>
          <span className="hint">An image was published, but its reference is unreadable.</span>
        </SystemNote>
      );
    }
    case "user.message":
      return <UserMessage text={String(p.text ?? "")} attachments={p.attachments} />;
    case "tool.call":
      return (
        <div>
          <div className="tool-line">
            <span style={{ color: p.ok ? "var(--green)" : "var(--red)" }}>{p.ok ? "✓" : "✕"}</span>
            <span>{p.name}</span>
            {p.output ? <span style={{ color: "var(--faint)" }}>{String(p.output).split("\n").length} lines</span> : null}
          </div>
        </div>
      );
    case "file.changed":
      return (
        <SystemNote>
          <span className="mono">{p.path}</span>
          <span style={{ color: "var(--green)" }}>+{p.additions}</span>
          <span style={{ color: "var(--red)" }}>−{p.deletions}</span>
        </SystemNote>
      );
    case "git.commit":
      return (
        <div>
          <span className="commit-line">
            <I.IconCommit size={13} />
            <span style={{ color: "var(--faint)" }}>{p.sha.slice(0, 7)}</span>
            {p.subject}
          </span>
        </div>
      );
    case "test.result":
      return (
        <div>
          <div className={`test-line ${p.status}`}>{p.name}</div>
        </div>
      );
    case "run.completed":
      return <RunCompletedEvent event={event} hasAnswer={hasAnswer} />;
    case "run.failed":
      return (
        <div>
          <div className="msg" style={{ color: "var(--red)" }}>
            {p.error}
          </div>
        </div>
      );
    case "run.stalled":
      return (
        <div>
          <div className="msg" style={{ color: "var(--amber)" }}>
            Stalled: {p.reason}
          </div>
        </div>
      );
    case "run.cancelled":
      return (
        <SystemNote>
          <span>Cancelled {p.reason ? `· ${p.reason}` : ""}</span>
        </SystemNote>
      );
    case "approval.requested":
      return (
        <SystemNote>
          <span style={{ color: "var(--amber)" }}>{p.title}</span>
        </SystemNote>
      );
    case "approval.resolved":
      return (
        <SystemNote>
          <span>Approval {p.decision}</span>
        </SystemNote>
      );
    case "attention.resolved":
      return (
        <SystemNote>
          <span style={{ color: "var(--faint)" }}>Attention resolved · {p.dedupeKey}</span>
        </SystemNote>
      );
    case "change.requested":
      return (
        <SystemNote>
          <span style={{ color: "var(--faint)" }}>Pull request requested</span>{" "}
          <span>{String(p.title)}</span>
          {p.draft ? <span style={{ color: "var(--faint)" }}>· draft</span> : null}
        </SystemNote>
      );
    case "change.opened":
      return (
        <SystemNote>
          <span>
            Opened{" "}
            <a href={String(p.url)} target="_blank" rel="noreferrer" className="pr-link">
              {String(p.provider) === "gitlab" ? "merge request" : "pull request"} #{String(p.number)}
            </a>{" "}
            <span style={{ color: "var(--faint)" }}>
              {String(p.head)} → {String(p.base)}
            </span>
          </span>
        </SystemNote>
      );
    case "change.ready":
      return (
        <SystemNote>
          <span>
            Marked{" "}
            <a href={String(p.url)} target="_blank" rel="noreferrer" className="pr-link">
              {String(p.provider) === "gitlab" ? "merge request" : "pull request"} #{String(p.number)}
            </a>{" "}
            ready for review
          </span>
        </SystemNote>
      );
    case "change.failed":
      return (
        <SystemNote>
          <span style={{ color: "var(--amber)" }}>
            {p.automatic ? "Could not open the pull request" : "Could not update the pull request"}: {String(p.error)}
          </span>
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
          <span className="mono">{event.type}</span>
        </SystemNote>
      );
  }
}
