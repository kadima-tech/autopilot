import { useEffect, useState } from "react";
import {
  PROJECT_TASK_STATUSES,
  type ProjectTaskStatus,
} from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { store, type UiState } from "../lib/store";
import { ImageGallery } from "./ImageGallery";
import * as I from "./icons";

const STATUS_LABEL: Record<ProjectTaskStatus, string> = {
  backlog: "Backlog",
  planned: "Planned",
  in_progress: "In progress",
  in_review: "In review",
  done: "Done",
  cancelled: "Cancelled",
};

function defaultProject(state: UiState): string {
  const scoped = state.boardFilters.projectIds;
  if (scoped.length > 0) return scoped[0]!;
  if (state.projectId !== "all") return state.projectId;
  return state.projects[0]?.id ?? "";
}

/**
 * The planning task editor.
 *
 * Creating records intent only; the Spawn action is the separate, explicit
 * step that creates a workstream and starts a run. Existing tasks show their
 * linked workstreams and the result each one produced, so the board is a
 * complete review surface rather than a list of titles.
 */
export function ProjectTaskDialog({ state }: { state: UiState }) {
  const editing = store.projectTask(state.projectTaskEditId);
  const creating = state.projectTaskNew && !editing;

  const [title, setTitle] = useState("");
  const [objective, setObjective] = useState("");
  const [projectId, setProjectId] = useState(defaultProject(state));
  const [status, setStatus] = useState<ProjectTaskStatus>("backlog");
  const [assigneeId, setAssigneeId] = useState("");
  const [assigneeName, setAssigneeName] = useState("");
  const [assigneeEmail, setAssigneeEmail] = useState("");
  const [needsDesign, setNeedsDesign] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const fullTask = editing ? (state.projectTasksFull?.[editing.id] ?? null) : null;
  useEffect(() => {
    if (editing) void store.loadProjectTask(editing.id);
  }, [editing?.id]);

  useEffect(() => {
    if (fullTask) setObjective(fullTask.objective);
  }, [fullTask?.objective]);

  useEffect(() => {
    if (editing) {
      setTitle(editing.title);
      // Cleared here; the full task (with its objective) arrives from the loader.
      setObjective("");
      setProjectId(editing.projectId);
      setStatus(editing.status);
      setAssigneeId(editing.assignee?.id ?? "");
      setAssigneeName(editing.assignee?.name ?? "");
      setAssigneeEmail(editing.assignee?.email ?? "");
      setNeedsDesign(editing.needsDesign);
    } else {
      setTitle("");
      setObjective("");
      setProjectId(defaultProject(state));
      setStatus(state.projectTaskNewStatus);
      setAssigneeId("");
      setAssigneeName("");
      setAssigneeEmail("");
      setNeedsDesign(false);
    }
    setError(null);
    // Reset only when the dialog target changes, not on every board refresh.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editing?.id, creating, state.projectTaskNewStatus]);

  const close = () => store.set({ projectTaskNew: false, projectTaskEditId: null });

  const submit = async () => {
    if (!title.trim()) {
      setError("A title is required.");
      return;
    }
    if (!projectId) {
      setError("Choose a project first.");
      return;
    }
    setBusy(true);
    setError(null);
    const assigneePatch = {
      ...(assigneeId.trim() ? { assigneeId: assigneeId.trim() } : {}),
      ...(assigneeName.trim() ? { assigneeName: assigneeName.trim() } : {}),
      ...(assigneeEmail.trim() ? { assigneeEmail: assigneeEmail.trim() } : {}),
    };
    const res = editing
      ? await postCommand("projectTask.update", {
          taskId: editing.id,
          title: title.trim(),
          objective,
          projectId,
          status,
          trigger: "status_edit",
          ...(editing.kind === "design" ? {} : { needsDesign }),
          // Explicit nulls clear an assignment in the editor.
          assigneeId: assigneeId.trim() || null,
          assigneeName: assigneeName.trim() || null,
          assigneeEmail: assigneeEmail.trim() || null,
        })
      : await postCommand("projectTask.create", {
          projectId,
          title: title.trim(),
          objective,
          status,
          ...(needsDesign
            ? { needsDesign: true }
            : {}),
          ...assigneePatch,
        });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not save the task.");
      return;
    }
    await store.refreshProjectTasks();
    close();
  };

  const remove = async () => {
    if (!editing) return;
    if (typeof window !== "undefined" && !window.confirm(`Delete "${editing.title}"? Linked workstreams are kept.`)) {
      return;
    }
    setBusy(true);
    const res = await postCommand("projectTask.delete", { taskId: editing.id });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not delete the task.");
      return;
    }
    await store.refreshProjectTasks();
    // Deleting from the detail page leaves nowhere to go; return to the board.
    store.set({ projectTaskDetailId: null });
    close();
  };

  const spawn = () => {
    if (!editing) return;
    store.set({ composerOpen: true, composerTaskId: editing.id, projectTaskEditId: null, projectTaskNew: false });
  };

  const openWorkstream = (id: string, wsProjectId: string) => {
    store.set({
      view: "workspace",
      projectId: wsProjectId,
      selectedId: id,
      projectTaskDetailId: null,
      projectTaskEditId: null,
    });
  };

  return (
    <div className="overlay" onMouseDown={(event) => event.target === event.currentTarget && close()}>
      <div className={`modal project-task-modal${editing ? " with-results" : ""}`} role="dialog" aria-label={editing ? "Edit task" : "New task"}>
        <div className="modal-head">
          <span>{editing ? "Task" : "New task"}</span>
          <button className="icon-btn" onClick={close} aria-label="Close">
            ×
          </button>
        </div>

        <div className="modal-body">
          <div className="field">
            <label htmlFor="ptask-title">Title</label>
            <input
              id="ptask-title"
              autoFocus
              value={title}
              placeholder="Ship the onboarding flow"
              onChange={(event) => setTitle(event.target.value)}
            />
          </div>

          <div className="field">
            <label htmlFor="ptask-objective">Objective</label>
            <textarea
              id="ptask-objective"
              rows={3}
              value={objective}
              placeholder="What should be true when this task is done? This becomes the default objective when a worker is spawned."
              onChange={(event) => setObjective(event.target.value)}
            />
          </div>

          <div className="field-row">
            <div className="field">
              <label htmlFor="ptask-project">Project</label>
              <select id="ptask-project" value={projectId} onChange={(event) => setProjectId(event.target.value)}>
                {state.projects.map((project) => (
                  <option key={project.id} value={project.id}>
                    {project.name}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="ptask-status">Status</label>
              <select
                id="ptask-status"
                value={status}
                onChange={(event) => setStatus(event.target.value as ProjectTaskStatus)}
              >
                {PROJECT_TASK_STATUSES.map((value) => (
                  <option key={value} value={value}>
                    {STATUS_LABEL[value]}
                  </option>
                ))}
              </select>
            </div>
          </div>

          {editing?.kind !== "design" ? <details className="design-activity-card"><summary>Assignment (optional)</summary>
          <div className="field-row">
            <div className="field">
              <label htmlFor="ptask-assignee-name">Assignee</label>
              <input
                id="ptask-assignee-name"
                value={assigneeName}
                placeholder="Unassigned"
                onChange={(event) => setAssigneeName(event.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="ptask-assignee-email">Assignee email</label>
              <input
                id="ptask-assignee-email"
                value={assigneeEmail}
                placeholder="Optional"
                onChange={(event) => setAssigneeEmail(event.target.value)}
              />
            </div>
          </div>
          <div className="field">
            <label htmlFor="ptask-assignee-id">Tracker user id</label>
            <input
              id="ptask-assignee-id"
              value={assigneeId}
              placeholder="Linear user id — used when claiming or syncing the assignee"
              onChange={(event) => setAssigneeId(event.target.value)}
            />
          </div>

          </details> : null}

          {editing?.kind === "design" ? <p className="hint">Workflow and output choices are available in Design before the first iteration.</p> : (
            <div className="design-dialog-section">
              <label className="design-needs-toggle"><input type="checkbox" checked={needsDesign} onChange={event => setNeedsDesign(event.target.checked)} />Needs design</label>
              <p className="hint">Creates a linked design ticket. Move that ticket to In Progress to explore directions and review outputs in Design.</p>
            </div>
          )}

          {editing?.externalSource ? (
            <div className="field">
              <label>External tracker</label>
              <div className="external-ticket">
                <a className="board-external-link" href={editing.externalUrl ?? undefined} target="_blank" rel="noreferrer">
                  <span className="tag board-source">{editing.externalSource === "linear" ? "Linear" : editing.externalSource}</span>
                  {editing.externalIdentifier ?? editing.externalId ?? "Issue"}
                  <I.IconArrowRight size={12} />
                </a>
                {editing.externalState ? (
                  <span className="external-ticket-state">{editing.externalState.name || editing.externalState.type}</span>
                ) : null}
                {editing.sync ? (
                  <span className="external-ticket-sync">
                    {editing.sync.pending ? "Local changes pending" : "In sync"}
                    {editing.sync.lastSyncedAt ? ` · ${editing.sync.lastSyncedAt}` : ""}
                  </span>
                ) : null}
              </div>
              {editing.sync?.error ? <div className="hint error">{editing.sync.error}</div> : null}
            </div>
          ) : null}

          {editing && editing.kind !== "design" ? (
            <div className="project-task-results">
              <div className="project-task-results-head">
                <span>Workstreams</span>
                <span className="count">{editing.workstreams.length}</span>
                <span className="grow" />
                <button className="btn tiny" disabled={status === "cancelled"} onClick={spawn}><I.IconPlay size={11} />Spawn worker</button>
              </div>

              {editing.workstreams.length === 0 ? (
                <div className="empty-note">
                  No workstream has been started for this task. Spawn a worker when you are ready to
                  begin; the component, harness and risk are chosen there.
                </div>
              ) : (
                <div className="project-task-workstreams">
                  {editing.workstreams.map((ws) => (
                    <div className="project-task-workstream" key={ws.id}>
                      <div className="project-task-workstream-head">
                        <span className={`pill ${ws.status}`}>{ws.status.replace(/_/g, " ")}</span>
                        <span className="project-task-workstream-title">{ws.title}</span>
                        <span className="grow" />
                        <button className="btn tiny" onClick={() => openWorkstream(ws.id, editing.projectId)}>
                          Open
                        </button>
                      </div>
                      <div className="project-task-workstream-meta">
                        <span className="mono">{ws.branch}</span>
                        {ws.prUrl ? (
                          <a href={ws.prUrl} target="_blank" rel="noreferrer">
                            {ws.prNumber ? `#${ws.prNumber}` : "Change request"}
                          </a>
                        ) : null}
                        {ws.resultDiffstat ? (
                          <span>
                            {ws.resultDiffstat.files} file{ws.resultDiffstat.files === 1 ? "" : "s"} · +
                            {ws.resultDiffstat.additions} −{ws.resultDiffstat.deletions}
                          </span>
                        ) : null}
                      </div>
                      {ws.resultSummary ? <div className="board-card-result">{ws.resultSummary.replace(/`/g, "")}</div> : null}
                      {ws.latestRun?.status === "failed" && ws.latestRun.error ? (
                        <div className="board-card-result error">{ws.latestRun.error}</div>
                      ) : null}
                      <ImageGallery images={ws.resultImages} compact className="project-task-images" />
                    </div>
                  ))}
                </div>
              )}
            </div>
          ) : editing?.kind === "design" ? null : (
            <div className="hint">
              Creating a task does not start an agent. Move it to In Progress (or use Spawn) when you are
              ready; the project and objective come from this task, and the harness, risk and config are
              chosen at spawn time. For a Linear-backed card, moving to In Progress also claims the ticket.
            </div>
          )}

          {error ? <div className="banner">{error}</div> : null}
        </div>

        <div className="modal-foot">
          {editing ? (
            <button className="btn danger" disabled={busy} onClick={() => void remove()}>
              Delete
            </button>
          ) : null}
          <span className="grow" />
          <button className="btn" onClick={close}>
            Cancel
          </button>
          {editing && editing.kind !== "design" ? (
            <button className="btn" disabled={busy || status === "cancelled"} onClick={spawn}>
              <I.IconPlay size={12} />
              Spawn worker
            </button>
          ) : null}
          <button className="btn primary" disabled={busy} onClick={() => void submit()}>
            {busy ? "Saving…" : editing ? "Save task" : "Create task"}
          </button>
        </div>
      </div>
    </div>
  );
}
