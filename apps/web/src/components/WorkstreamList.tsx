import type { WorkstreamView } from "@autopilot/contracts";
import { relativeTime } from "../lib/api";
import { store, type UiState } from "../lib/store";

const STATUS_LABEL: Record<string, string> = {
  queued: "Queued",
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

  return (
    <div className="list-pane">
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
          <button
            key={ws.id}
            className="ws-item"
            data-selected={state.selectedId === ws.id}
            onClick={() => store.set({ selectedId: ws.id })}
          >
            <div className="ws-top">
              <span className={`pill ${ws.status}`}>{STATUS_LABEL[ws.status] ?? ws.status}</span>
              <span className="ws-title">{ws.title}</span>
              {ws.attentions.length > 0 && (
                <span className="count attention" style={{ minWidth: 18 }}>
                  {ws.attentions.length}
                </span>
              )}
            </div>
            <div className="ws-meta">
              <span>{projectName(ws.projectId)}</span>
              <span>·</span>
              <span>{ws.latestRun?.model?.split("/")[0] ?? "—"}</span>
              <span>·</span>
              <span>{relativeTime(ws.updatedAt)}</span>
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
          </button>
        ))}
      </div>
    </div>
  );
}
