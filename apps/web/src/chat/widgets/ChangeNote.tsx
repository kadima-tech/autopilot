import type { ChatEntry } from "@autopilot/contracts";
import { SystemNote } from "../entries/SystemNote";

/** Pull/merge request lifecycle lines; the event type tells opened from ready apart. */
export function ChangeNote({ entry, data: p }: { entry: ChatEntry; data: Record<string, any> }) {
  switch (entry.eventType) {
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
    default:
      return (
        <SystemNote>
          <span style={{ color: "var(--faint)" }}>Pull request requested</span>{" "}
          <span>{String(p.title)}</span>
          {p.draft ? <span style={{ color: "var(--faint)" }}>· draft</span> : null}
        </SystemNote>
      );
  }
}
