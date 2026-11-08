import type { WorkstreamView } from "@autopilot/contracts";
import { postCommand, relativeTime } from "../lib/api";
import { workstreamReviewLabel } from "../lib/change";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

const STATUS_LABEL: Record<string, string> = {
  backlog: "Backlog",
  queued: "Queued",
  in_progress: "In progress",
  running: "Running",
  needs_action: "Needs action",
  ready_for_review: "Review",
  ready_to_merge: "Ready",
  done: "Merged",
  failed: "Failed",
  cancelled: "Cancelled",
};

interface Props {
  state: UiState;
  workstreams: WorkstreamView[];
  wide?: boolean;
}

export function WorkstreamList({ state, workstreams, wide }: Props) {
  const projectName = (id: string) => state.projects.find((p) => p.id === id)?.name ?? "—";

  const archive = async (id: string) => {
    await postCommand("workstream.archive", { workstreamId: id });
    void store.refreshArchived();
  };

  return (
    <div className="list-pane" id="workstream-list-pane">
      <div className="list-head">
        <span>{state.projectId === "all" ? "All work" : projectName(state.projectId)}</span>
        <span className="grow" />
        <span>{workstreams.length}</span>
      </div>

      <div className="list-scroll">
        {workstreams.length === 0 && (
          <div className="empty-note" style={{ padding: "18px 16px" }}>
            No workstreams yet.
            <br />
            Press ⌘N to create one.
          </div>
        )}

        {workstreams.map((ws) => (
          <div
            key={ws.id}
            className="ws-item"
            role="button"
            tabIndex={0}
            data-selected={state.selectedId === ws.id}
            onClick={() => store.set({ selectedId: ws.id })}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                store.set({ selectedId: ws.id });
              }
            }}
          >
            <div className="ws-top">
              <span className={`pill ${ws.status}`}>
                {workstreamReviewLabel(ws) ?? STATUS_LABEL[ws.status] ?? ws.status}
              </span>
              <span className="ws-title">{ws.title}</span>
              {ws.source === "conductor" && <span className="tag">conductor</span>}
              {ws.attentions.length > 0 && (
                <span className="count attention" style={{ minWidth: 18 }}>
                  {ws.attentions.length}
                </span>
              )}
              <span className="ws-actions">
                <button
                  className="btn tiny"
                  title="Archive this branch — hide it from the lists"
                  aria-label={`Archive ${ws.title}`}
                  onClick={(event) => {
                    event.stopPropagation();
                    void archive(ws.id);
                  }}
                >
                  <I.IconArchive size={12} />
                </button>
              </span>
            </div>
            <div className="ws-meta">
              <span>{projectName(ws.projectId)}</span>
              <span>·</span>
              <span>{ws.latestRun?.model?.split("/")[0] ?? ws.importedSession?.model?.split("/")[0] ?? "—"}</span>
              <span>·</span>
              <span>{relativeTime(ws.updatedAt)}</span>
              {!wide && ws.source === "conductor" && (
                <>
                  <span>·</span>
                  <span className="mono">{ws.branch}</span>
                </>
              )}
              {wide && (
                <>
                  <span>·</span>
                  <span className="mono">{ws.branch}</span>
                </>
              )}
              {ws.stats.filesChanged > 0 && (
                <>
                  <span>·</span>
                  <span>{ws.stats.filesChanged} files</span>
                  <span style={{ color: "var(--green)" }}>+{ws.stats.additions}</span>
                  <span style={{ color: "var(--red)" }}>−{ws.stats.deletions}</span>
                </>
              )}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
