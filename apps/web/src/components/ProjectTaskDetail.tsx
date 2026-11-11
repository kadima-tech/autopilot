import { useEffect, useState } from "react";
import {
  PROJECT_NOTE_STATUS_LABELS,
  type ProjectTaskAssignee,
  type ProjectTaskStatus,
  type ProjectTaskSummary,
  type WorkstreamStatus,
} from "@autopilot/contracts";
import { postCommand, relativeTime } from "../lib/api";
import { store, type UiState } from "../lib/store";
import { ImageGallery } from "./ImageGallery";
import { DesignTicketPanel, FeatureDesignPanel } from "./DesignTicketPanel";
import { GithubReconnect } from "./GithubReconnect";
import { Markdown } from "./Markdown";
import * as I from "./icons";

const STATUS_LABEL: Record<ProjectTaskStatus, string> = {
  backlog: "Backlog",
  planned: "Planned",
  in_progress: "In progress",
  in_review: "In review",
  done: "Done",
  cancelled: "Cancelled",
};

function projectName(state: UiState, projectId: string): string {
  return state.projects.find((project) => project.id === projectId)?.name ?? "Unknown project";
}

/** The GitHub connection behind a task, when the snapshot has it loaded. */
function githubIntegrationFor(state: UiState, projectId: string) {
  const project = state.projects.find((candidate) => candidate.id === projectId);
  return project?.integrations?.find((integration) => integration.provider === "github") ?? null;
}

function statusLabel(status: WorkstreamStatus): string {
  return status.replace(/_/g, " ");
}

function statusTone(status: WorkstreamStatus): string {
  switch (status) {
    case "done":
    case "running":
      return "green";
    case "needs_action":
    case "failed":
      return "red";
    case "ready_for_review":
    case "ready_to_merge":
      return "violet";
    case "in_progress":
    case "queued":
      return "amber";
    default:
      return "dim";
  }
}

function assigneeInitials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0]!.slice(0, 2).toUpperCase();
  return `${parts[0]![0] ?? ""}${parts.at(-1)![0] ?? ""}`.toUpperCase();
}

function sourceLabel(task: ProjectTaskSummary): string {
  const provider =
    task.externalSource === "linear"
      ? "Linear"
      : task.externalSource === "github"
        ? "GitHub"
        : task.externalSource ?? "External";
  const ticket = task.externalIdentifier ?? (task.externalNumber ? `#${task.externalNumber}` : null);
  return ticket ? `${provider} · ${ticket}` : provider;
}

function openWorkstream(task: ProjectTaskSummary, workstreamId: string) {
  store.set({
    view: "workspace",
    projectId: task.projectId,
    selectedId: workstreamId,
    projectTaskDetailId: null,
    projectTaskEditId: null,
  });
}

/**
 * Assign or reassign the ticket's owner without leaving the detail page.
 *
 * Owner is a field on the ticket, so this writes the existing
 * `projectTask.assign` command and re-reads the board. "Assign to me" uses the
 * same local viewer identity as the My work scope; there is no second owner
 * list to keep in sync.
 */
function TaskAssigneeEditor({ task, state }: { task: ProjectTaskSummary; state: UiState }) {
  const viewer = state.boardFilters?.viewer ?? null;
  const [open, setOpen] = useState(false);
  const [name, setName] = useState(task.assignee?.name ?? "");
  const [email, setEmail] = useState(task.assignee?.email ?? "");
  const [trackerId, setTrackerId] = useState(task.assignee?.id ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setName(task.assignee?.name ?? "");
    setEmail(task.assignee?.email ?? "");
    setTrackerId(task.assignee?.id ?? "");
    setError(null);
  }, [task.id, task.assignee?.id, task.assignee?.name, task.assignee?.email]);

  const assign = async (assignee: ProjectTaskAssignee | null) => {
    setBusy(true);
    setError(null);
    let res: Awaited<ReturnType<typeof postCommand>>;
    try {
      res = await postCommand("projectTask.assign", {
        taskId: task.id,
        assigneeId: assignee?.id ?? null,
        assigneeName: assignee?.name ?? null,
        assigneeEmail: assignee?.email ?? null,
      });
    } catch {
      setBusy(false);
      setError("Could not reach the server to update the owner.");
      return;
    }
    if (!res.ok) {
      setBusy(false);
      setError(res.error ?? "Could not update the owner.");
      return;
    }
    // The board read model owns the visible owner; refresh it rather than
    // keeping a second copy in this component.
    await store.refreshProjectTasks();
    setBusy(false);
    setOpen(false);
  };

  const save = () => {
    const trimmed = name.trim();
    if (!trimmed) {
      setError("An owner needs a name. Use Unassign to clear it.");
      return;
    }
    void assign({
      id: trackerId.trim() || null,
      name: trimmed,
      email: email.trim() || null,
    });
  };

  return (
    <div className="task-page-assignee-editor">
      <div className="task-page-assignee-current">
        {task.assignee ? (
          <span className="task-page-assignee">
            <span className="board-assignee-avatar">{assigneeInitials(task.assignee.name)}</span>
            <span>
              {task.assignee.name}
              {task.assignee.email ? (
                <span className="task-page-meta-sub">{task.assignee.email}</span>
              ) : null}
            </span>
          </span>
        ) : (
          <span className="faint">Unassigned</span>
        )}
      </div>
      <div className="task-page-assignee-actions">
        <button
          type="button"
          className="btn tiny"
          disabled={!viewer || busy}
          title={
            viewer
              ? `Assign this ticket to ${viewer.name}`
              : "Set who you are on the planning board first"
          }
          onClick={() =>
            viewer &&
            void assign({ id: viewer.id, name: viewer.name, email: viewer.email })
          }
        >
          Assign to me
        </button>
        {task.assignee ? (
          <button type="button" className="btn tiny" disabled={busy} onClick={() => void assign(null)}>
            Unassign
          </button>
        ) : null}
        <button type="button" className="btn tiny" disabled={busy} onClick={() => setOpen((value) => !value)}>
          {open ? "Cancel" : "Change owner"}
        </button>
      </div>
      {!viewer ? (
        <p className="hint">
          Set <strong>who you are</strong> in the planning board&apos;s view bar to use Assign to me.
        </p>
      ) : null}
      {open ? (
        <div className="task-assignee-form">
          <label className="field">
            Owner name
            <input
              aria-label="Owner name"
              value={name}
              placeholder="Unassigned"
              onChange={(event) => setName(event.target.value)}
            />
          </label>
          <label className="field">
            Owner email
            <input
              aria-label="Owner email"
              type="email"
              value={email}
              placeholder="Optional"
              onChange={(event) => setEmail(event.target.value)}
            />
          </label>
          <label className="field">
            Tracker user id
            <input
              aria-label="Owner tracker user id"
              value={trackerId}
              placeholder="Linear user id — used when claiming or syncing"
              onChange={(event) => setTrackerId(event.target.value)}
            />
          </label>
          <div className="row">
            <button type="button" className="btn tiny primary" disabled={busy} onClick={save}>
              Save owner
            </button>
            <button
              type="button"
              className="btn tiny"
              disabled={busy}
              onClick={() => {
                setName("");
                setEmail("");
                setTrackerId("");
                void assign(null);
              }}
            >
              Clear owner
            </button>
          </div>
        </div>
      ) : null}
      {error ? (
        <p className="error-text" role="alert">
          {error}
        </p>
      ) : null}
    </div>
  );
}

/**
 * The planning task detail page.
 *
 * This used to be a modal. A task can collect several workstreams, their
 * summaries, screenshots and tracker metadata, so the editor needs far more
 * room than a dialog can offer. The page is the review surface; editing stays
 * in the focused task dialog opened from here.
 */
export function ProjectTaskDetail({ state }: { state: UiState }) {
  const task = state.projectTaskDetailId
    ? (state.projectTasks.find((candidate) => candidate.id === state.projectTaskDetailId) ?? null)
    : null;

  useEffect(() => {
    if (!state.projectTasksLoaded) void store.refreshProjectTasks();
  }, [state.projectTasksLoaded]);

  // The board carries only what a card renders; the body of the task is read
  // here, when it is actually shown.
  const fullTask = task ? (state.projectTasksFull?.[task.id] ?? null) : null;
  const [ignoreBusy, setIgnoreBusy] = useState(false);
  useEffect(() => {
    if (task?.kind === "design") { store.openDesignTask(task.id); return; }
    if (task) void store.loadProjectTask(task.id);
  }, [task?.id]);

  const objective = fullTask?.objective ?? "";

  if (!task) {
    return (
      <div className="task-page">
        <button className="btn tiny task-page-back" onClick={() => store.closeProjectTask()}>
          <I.IconChevron size={11} style={{ transform: "rotate(90deg)" }} />
          Planning board
        </button>
        <div className="task-page-missing">
          {state.projectTasksLoaded
            ? "This task no longer exists. It may have been deleted from another window."
            : "Loading planning task…"}
        </div>
      </div>
    );
  }

  const project = projectName(state, task.projectId);
  const done = task.workstreams.filter((ws) => ws.status === "done").length;
  const running = task.workstreams.filter((ws) => ws.status === "running").length;
  const failed = task.workstreams.filter((ws) => ws.status === "failed").length;
  const actionCount = task.progress.needsAction;
  const githubIntegration = githubIntegrationFor(state, task.projectId);
  const needsGithubReauth =
    task.delivery.needsReauthorization && task.delivery.provider === "github";
  const toggleIgnored = async () => {
    setIgnoreBusy(true);
    await store.setProjectTaskIgnored(task.id, !task.ignored);
    setIgnoreBusy(false);
  };

  return (
    <div className="task-page">
      <button className="btn tiny task-page-back" onClick={() => store.closeProjectTask()}>
        <I.IconChevron size={11} style={{ transform: "rotate(90deg)" }} />
        Planning board
      </button>

      <header className="task-page-hero">
        <div className="task-page-heading">
          <div className="task-page-eyebrow">
            <span className={`pill ${task.status}`}>{STATUS_LABEL[task.status]}</span>
            <span className="tag board-kind">{task.kind === "design" ? "Design ticket" : "Feature"}</span>
            {task.ignored ? (
              <span
                className="tag board-ignored-tag"
                title="Hidden from the default board; the ticket and its external issue are unchanged"
              >
                <I.IconEyeOff size={10} />
                Ignored
              </span>
            ) : null}
            <span>{project}</span>
            {task.delivery.source !== "platform" && task.externalSource ? (
              <span className="tag board-source" title={`Delivery source: ${task.delivery.label}`}>
                {sourceLabel(task)}
              </span>
            ) : (
              <span
                className="tag board-source local"
                title={task.delivery.reason ?? "The Autopilot board is the source of truth"}
              >
                Platform
              </span>
            )}
            {task.assignee ? (
              <span className="task-page-assignee">
                <span className="board-assignee-avatar">{assigneeInitials(task.assignee.name)}</span>
                {task.assignee.name}
              </span>
            ) : (
              <span className="faint">Unassigned</span>
            )}
            {task.sync?.pending ? (
              <span className="board-sync-pending" title="Local changes waiting to sync">
                ↻ sync pending
              </span>
            ) : null}
          </div>

          <h1 className="task-page-title">{task.title}</h1>

          <div className="task-page-actions">
            <button
              className="btn"
              onClick={() => store.set({ projectTaskEditId: task.id, projectTaskNew: false })}
            >
              <I.IconSettings size={12} />
              Edit task
            </button>
            {task.kind === "design" ? (
              <button
                className="btn primary"
                disabled={task.status === "done" || task.status === "cancelled" || Boolean(task.design?.awaitingGate)}
                title={
                  task.design?.awaitingGate
                    ? "Decide the pending design gate first"
                    : "Run the next design stage; it never starts a worker"
                }
                onClick={() => void store.startDesignTicket(task.id)}
              >
                <I.IconPlay size={12} />
                Start design
              </button>
            ) : (
              <button
                className="btn primary"
                disabled={task.status === "cancelled"}
                onClick={() => store.set({ composerOpen: true, composerTaskId: task.id })}
              >
                <I.IconPlay size={12} />
                Spawn worker
              </button>
            )}
            <button
              className="btn"
              onClick={() =>
                store.set({
                  view: "projects",
                  projectDetailId: task.projectId,
                  projectTaskDetailId: null,
                })
              }
            >
              <I.IconLayers size={12} />
              Open project
            </button>
          </div>
        </div>

        <div className="task-page-metrics">
          <div className="task-page-metric">
            <span className="task-page-metric-value">{task.workstreams.length}</span>
            <span className="task-page-metric-label">workstreams</span>
            <span className="task-page-metric-hint">
              {done} done · {running} running
            </span>
          </div>
          <div className="task-page-metric">
            <span className="task-page-metric-value">{task.stats.filesChanged}</span>
            <span className="task-page-metric-label">files changed</span>
            <span className="task-page-metric-hint">
              <span className="add">+{task.stats.additions}</span>{" "}
              <span className="del">−{task.stats.deletions}</span>
            </span>
          </div>
          <div className="task-page-metric">
            <span className="task-page-metric-value">{task.stats.testsPassed}</span>
            <span className="task-page-metric-label">tests passed</span>
            <span className={`task-page-metric-hint${task.stats.testsFailed > 0 ? " del" : ""}`}>
              {task.stats.testsFailed > 0 ? `${task.stats.testsFailed} failed` : "no failures"}
            </span>
          </div>
          <div className="task-page-metric">
            <span className={`task-page-metric-value${actionCount > 0 ? " warn" : ""}`}>{actionCount}</span>
            <span className="task-page-metric-label">need action</span>
            <span className="task-page-metric-hint">
              {failed > 0 ? `${failed} failed` : task.progress.total > 0 ? `${done}/${task.progress.total} done` : "not started"}
            </span>
          </div>
        </div>
      </header>

      {needsGithubReauth ? (
        <div className="banner task-page-auth-banner">
          <div>
            <strong>GitHub needs reauthorization.</strong>{" "}
            {task.delivery.reason ??
              "The saved credential was rejected, so this card is on the platform-only fallback."}
          </div>
          <GithubReconnect
            projectId={task.projectId}
            {...(githubIntegration ? { integrationId: githubIntegration.id } : {})}
            label="Reconnect GitHub"
            disabled={githubIntegration?.auth?.reconnectable === false}
            disabledHint={
              githubIntegration?.auth?.reconnectable === false
                ? "Set GITHUB_OAUTH_CLIENT_ID in the checkout's .env and enable Device Flow on that OAuth App."
                : null
            }
            onReconnected={(message) => store.set({ banner: message })}
          />
        </div>
      ) : null}

      <div className="task-page-layout">
        <div className="task-page-main">
          <section className="task-page-panel">
            <div className="task-page-panel-head">
              <span>Objective</span>
              <span className="grow" />
              <span className="task-page-updated" title={task.updatedAt}>
                Updated {relativeTime(task.updatedAt)}
              </span>
            </div>
            {objective.trim() ? (
              <div className="task-page-objective">
                <Markdown text={objective} />
              </div>
            ) : (
              <div className="task-page-empty">
                No objective yet. Use <strong>Edit task</strong> to describe what should be true when this
                work is done — it becomes the default objective when a worker is spawned.
              </div>
            )}
          </section>

          {fullTask ? (
            task.kind === "design" ? (
              <DesignTicketPanel task={fullTask} />
            ) : (
              <FeatureDesignPanel task={fullTask} />
            )
          ) : (
            <section className="task-page-panel">
              <div className="empty-note">Loading design state…</div>
            </section>
          )}

          {task.kind !== "design" ? (
          <section className="task-page-panel">
            <div className="task-page-panel-head">
              <span>Workstreams</span>
              <span className="count">{task.workstreams.length}</span>
              <span className="grow" />
              <button
                className="btn tiny"
                disabled={task.status === "cancelled"}
              onClick={() => store.set({ composerOpen: true, composerTaskId: task.id })}
              >
                <I.IconPlay size={11} />
                Spawn worker
              </button>
            </div>

            {task.workstreams.length === 0 ? (
              <div className="task-page-empty">
                No workstream has been started for this task. Spawn a worker when you are ready to begin;
                the component, harness and risk are chosen there.
              </div>
            ) : (
              <div className="task-page-workstreams">
                {task.workstreams.map((ws) => (
                  <article className="task-page-workstream" key={ws.id}>
                    <div className="task-page-workstream-head">
                      <span className={`pill ${ws.status}`}>{statusLabel(ws.status)}</span>
                      <span className="task-page-workstream-title">{ws.title}</span>
                      <span className={`status-dot ${statusTone(ws.status)}`} />
                      <span className="grow" />
                      <button className="btn tiny" onClick={() => openWorkstream(task, ws.id)}>
                        Open workstream
                        <I.IconArrowRight size={11} />
                      </button>
                    </div>

                    <div className="task-page-workstream-meta">
                      <span className="mono">
                        <I.IconBranch size={10} /> {ws.branch}
                      </span>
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
                      <span>
                        {ws.runCount} run{ws.runCount === 1 ? "" : "s"}
                      </span>
                      <span title={ws.updatedAt}>{relativeTime(ws.updatedAt)}</span>
                    </div>

                    {ws.latestRun?.status === "failed" && ws.latestRun.error ? (
                      <div className="task-page-workstream-error">
                        <I.IconAlert size={11} />
                        {ws.latestRun.error}
                      </div>
                    ) : null}

                    {ws.resultSummary ? (
                      <div className="task-page-workstream-result">
                        <Markdown text={ws.resultSummary} />
                      </div>
                    ) : null}

                    <ImageGallery images={ws.resultImages} compact className="task-page-images" />
                  </article>
                ))}
              </div>
            )}
          </section>
          ) : (
            <section className="task-page-panel">
              <div className="task-page-panel-head">
                <span>Execution</span>
              </div>
              <div className="task-page-empty">
                This design ticket never starts a worker. Its output is the pinned spec attached to the
                feature ticket when G3 is approved.
              </div>
            </section>
          )}
        </div>

        <aside className="task-page-side">
          <section className="task-page-panel">
            <div className="task-page-panel-head">
              <span>Details</span>
            </div>
            <dl className="task-page-meta">
              <div>
                <dt>Status</dt>
                <dd>
                  <span className={`pill ${task.status}`}>{STATUS_LABEL[task.status]}</span>
                </dd>
              </div>
              <div>
                <dt>Kind</dt>
                <dd>{task.kind === "design" ? "Design ticket" : "Feature"}</dd>
              </div>
              {task.designForTaskId ? (
                <div>
                  <dt>Design for</dt>
                  <dd>
                    <button className="btn tiny" onClick={() => store.openProjectTask(task.designForTaskId!)}>
                      {task.designForTaskTitle ?? "Feature ticket"}
                    </button>
                  </dd>
                </div>
              ) : null}
              {task.designTicket ? (
                <div>
                  <dt>Design ticket</dt>
                  <dd>
                    <button className="btn tiny" onClick={() => store.openProjectTask(task.designTicket!.id)}>
                      {task.designTicket.title}
                    </button>
                  </dd>
                </div>
              ) : null}
              {fullTask?.originNote ? (
                <div>
                  <dt>From note</dt>
                  <dd>
                    <button
                      className="btn tiny"
                      onClick={() => store.openNote(task.projectId, fullTask.originNote!.id)}
                    >
                      {fullTask.originNote.title.trim() || "Untitled note"}
                    </button>
                    <span className="task-page-meta-sub">
                      {PROJECT_NOTE_STATUS_LABELS[fullTask.originNote.status]}
                    </span>
                  </dd>
                </div>
              ) : null}
              <div>
                <dt>Project</dt>
                <dd>{project}</dd>
              </div>
              <div>
                <dt>Assignee</dt>
                <dd>
                  <TaskAssigneeEditor task={task} state={state} />
                </dd>
              </div>
              <div>
                <dt>Delivery source</dt>
                <dd>
                  <span className="tag board-source">{task.delivery.label}</span>
                  {task.delivery.reason ? (
                    <span className="task-page-meta-sub">{task.delivery.reason}</span>
                  ) : null}
                </dd>
              </div>
              <div>
                <dt>Created</dt>
                <dd title={task.createdAt}>{relativeTime(task.createdAt)}</dd>
              </div>
              <div>
                <dt>Updated</dt>
                <dd title={task.updatedAt}>{relativeTime(task.updatedAt)}</dd>
              </div>
              <div>
                <dt>Task id</dt>
                <dd className="mono">{task.id}</dd>
              </div>
            </dl>
          </section>

          {task.externalSource ? (
            <section className="task-page-panel">
              <div className="task-page-panel-head">
                <span>External tracker</span>
                <span className="tag board-source">
                  {task.externalSource === "linear"
                    ? "Linear"
                    : task.externalSource === "github"
                      ? "GitHub Issues"
                      : task.externalSource}
                </span>
              </div>
              <div className="task-page-external">
                <a
                  className="board-external-link"
                  href={task.externalUrl ?? undefined}
                  target={task.externalUrl ? "_blank" : undefined}
                  rel="noreferrer"
                >
                  {task.externalIdentifier ?? task.externalId ?? "Issue"}
                  {task.externalUrl ? <I.IconArrowRight size={12} /> : null}
                </a>
                {task.externalState ? (
                  <span className="external-ticket-state">
                    {task.externalState.name || task.externalState.type}
                  </span>
                ) : null}
              </div>
              <div className="task-page-ignore">
                <div className="task-page-ignore-copy">
                  <strong>{task.ignored ? "Ignored on this board" : "Set this ticket aside"}</strong>
                  <span className="task-page-meta-sub">
                    {task.ignored
                      ? "Hidden by default. Restoring brings it back with its external link and history intact."
                      : "Ignoring hides an imported ticket without cancelling it or changing the external issue."}
                  </span>
                </div>
                <button
                  type="button"
                  className="btn tiny"
                  disabled={ignoreBusy}
                  aria-pressed={task.ignored}
                  aria-label={
                    task.ignored
                      ? `Restore external ticket ${task.externalIdentifier ?? task.title} to the board`
                      : `Ignore external ticket ${task.externalIdentifier ?? task.title} on the board`
                  }
                  onClick={() => void toggleIgnored()}
                >
                  {task.ignored ? <I.IconRestore size={11} /> : <I.IconEyeOff size={11} />}
                  {task.ignored ? "Restore to board" : "Ignore on board"}
                </button>
              </div>
              {task.sync ? (
                <div className="task-page-sync">
                  <span>{task.sync.pending ? "Local changes pending" : "In sync"}</span>
                  {task.sync.lastSyncedAt ? (
                    <span title={task.sync.lastSyncedAt}>
                      Last synced {relativeTime(task.sync.lastSyncedAt)}
                    </span>
                  ) : null}
                </div>
              ) : null}
              {task.sync?.error ? <div className="task-page-error">{task.sync.error}</div> : null}
            </section>
          ) : null}

          <section className="task-page-panel">
            <div className="task-page-panel-head">
              <span>Result totals</span>
              <span className="count">{task.stats.commits}</span>
            </div>
            <dl className="task-page-meta task-page-totals">
              <div>
                <dt>Files changed</dt>
                <dd>{task.stats.filesChanged}</dd>
              </div>
              <div>
                <dt>Additions</dt>
                <dd className="green">+{task.stats.additions}</dd>
              </div>
              <div>
                <dt>Deletions</dt>
                <dd className="red">−{task.stats.deletions}</dd>
              </div>
              <div>
                <dt>Commits</dt>
                <dd>{task.stats.commits}</dd>
              </div>
              <div>
                <dt>Tests</dt>
                <dd>
                  {task.stats.testsPassed} passed
                  {task.stats.testsFailed > 0 ? ` · ${task.stats.testsFailed} failed` : ""}
                </dd>
              </div>
            </dl>
          </section>
        </aside>
      </div>
    </div>
  );
}
