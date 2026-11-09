import { useEffect, useState } from "react";
import { PROJECT_STAGES, PROJECT_STAGE_LABELS, type ProjectStage } from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

interface Props {
  state: UiState;
}

interface RepoDraft {
  name: string;
  remoteUrl: string;
  defaultBranch: string;
}

const EMPTY_REPO: RepoDraft = { name: "", remoteUrl: "", defaultBranch: "main" };

function repoPayload(draft: RepoDraft) {
  return {
    name: draft.name.trim() || undefined,
    remoteUrl: draft.remoteUrl.trim() || undefined,
    defaultBranch: draft.defaultBranch.trim() || undefined,
  };
}

function repositorySummary(remoteUrl: string | null): string {
  return remoteUrl ? remoteUrl : "Local only — no remote";
}

/**
 * Create a project, or manage the repositories attached to an existing one.
 *
 * Projects used to be created as a side effect of importing a repository. That
 * made the repository the identity of the project and left no way to add a
 * second checkout. This dialog treats the project as the container: it can be
 * named and described before any repository exists, and repositories are added
 * or removed independently of its planning tasks.
 */
export function ProjectDialog({ state }: Props) {
  const open = state.projectDialogOpen === true;
  const managingId = state.projectManageId ?? null;
  const managing = managingId
    ? (state.projects.find((project) => project.id === managingId) ?? null)
    : null;

  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [stage, setStage] = useState<ProjectStage>("planning");
  const [firstRepo, setFirstRepo] = useState<RepoDraft>(EMPTY_REPO);
  const [newRepo, setNewRepo] = useState<RepoDraft>(EMPTY_REPO);
  const [assignRepoId, setAssignRepoId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setError(null);
    setNote(null);
    setNewRepo(EMPTY_REPO);
    setAssignRepoId("");
    if (managing) {
      setName(managing.name);
      setDescription(managing.description ?? "");
      setStage(managing.stage);
      setFirstRepo(EMPTY_REPO);
    } else {
      setName("");
      setDescription("");
      setStage("planning");
      setFirstRepo(EMPTY_REPO);
    }
    // Reset only when the dialog opens or switches to another project; a
    // background snapshot refresh must not wipe what the user is typing.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, managingId]);

  if (!open) return null;

  const close = () => {
    if (busy) return;
    store.set({ projectDialogOpen: false, projectManageId: null });
  };

  const refresh = async () => {
    await store.refreshSnapshot();
    if (store.state.projectTasksLoaded) await store.refreshProjectTasks();
  };

  const create = async () => {
    if (!name.trim()) {
      setError("A project name is required.");
      return;
    }
    if (firstRepo.name.trim() && !firstRepo.remoteUrl.trim()) {
      setError("Enter a remote URL (or a local checkout path) for the first repository, or leave its name blank.");
      return;
    }
    setBusy(true);
    setError(null);
    const hasRepo = Boolean(firstRepo.remoteUrl.trim());
    const res = await postCommand("project.create", {
      name: name.trim(),
      description: description.trim(),
      stage,
      repositories: hasRepo ? [repoPayload(firstRepo)] : [],
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not create the project.");
      return;
    }
    await refresh();
    const projectId = res.result?.projectId;
    if (typeof projectId === "string" && store.visibleProjects().some((project) => project.id === projectId)) {
      store.set({
        projectId,
        ...(store.state.view === "projects" ? { projectDetailId: projectId } : {}),
      });
    }
    close();
  };

  const saveProject = async () => {
    if (!managing) return;
    if (!name.trim()) {
      setError("A project name is required.");
      return;
    }
    setBusy(true);
    setError(null);
    const res = await postCommand("project.update", {
      projectId: managing.id,
      name: name.trim(),
      description: description.trim(),
      stage,
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not save the project.");
      return;
    }
    await refresh();
    setNote("Project saved.");
  };

  const addRepository = async () => {
    if (!managing) return;
    if (!newRepo.remoteUrl.trim()) {
      setError("Enter a remote URL or a local checkout path for the repository.");
      return;
    }
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.addRepository", {
      projectId: managing.id,
      ...repoPayload(newRepo),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not add the repository.");
      return;
    }
    setNewRepo(EMPTY_REPO);
    await refresh();
    setNote("Repository added.");
  };

  const removeRepository = async (repoId: string) => {
    if (!managing) return;
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.removeRepository", {
      projectId: managing.id,
      repoId,
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not remove the repository.");
      return;
    }
    await refresh();
    setNote("Repository removed.");
  };

  const assignRepository = async () => {
    if (!managing || !assignRepoId) return;
    const choice = assignable.find((entry) => entry.repo.id === assignRepoId);
    setBusy(true);
    setError(null);
    setNote(null);
    const res = await postCommand("project.assignRepository", {
      projectId: managing.id,
      repoId: assignRepoId,
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error ?? "Could not assign the repository.");
      return;
    }
    setAssignRepoId("");
    await refresh();

    const moved = Number(res.result?.movedWorkstreams ?? 0);
    const cleared = Number(res.result?.clearedPlanningLinks ?? 0);
    const removed = res.result?.sourceProjectRemoved === true;
    const message = [`Assigned ${choice?.repo.name ?? "the repository"}`];
    if (moved > 0) message.push(`${moved} workstream${moved === 1 ? "" : "s"} moved`);
    if (cleared > 0) message.push(`${cleared} planning link${cleared === 1 ? "" : "s"} cleared`);
    if (removed && choice) message.push(`${choice.project.name} was removed because it is now empty`);
    setNote(`${message.join(" · ")}.`);
  };

  const repositories = managing?.repositories ?? [];
  const activeWorkstreams = repositories.reduce((sum, repo) => sum + repo.activeWorkstreams, 0);
  const assignable = managing
    ? state.projects
        .filter((project) => project.id !== managing.id)
        .flatMap((project) =>
          (project.repositories ?? []).map((repo) => ({
            repo,
            project,
          })),
        )
    : [];

  return (
    <div className="overlay" onMouseDown={(event) => event.target === event.currentTarget && close()}>
      <div className="modal wide project-modal" role="dialog" aria-label={managing ? "Manage project" : "New project"}>
        <div className="modal-head">
          <span>{managing ? `Project settings · ${managing.name}` : "New project"}</span>
          <button className="icon-btn" onClick={close} disabled={busy} aria-label="Close">
            <I.IconX size={14} />
          </button>
        </div>

        <div className="modal-body">
          {note && <div className="banner neutral">{note}</div>}
          {error && <div className="banner">{error}</div>}

          <div className="field">
            <label htmlFor="project-name">Name</label>
            <input
              id="project-name"
              autoFocus
              value={name}
              placeholder="Checkout"
              onChange={(event) => setName(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                  void (managing ? saveProject() : create());
                }
              }}
            />
          </div>

          <div className="field">
            <label htmlFor="project-description">Description</label>
            <textarea
              id="project-description"
              rows={2}
              value={description}
              placeholder="What this project is for, and what its repositories have in common."
              onChange={(event) => setDescription(event.target.value)}
            />
          </div>

          <div className="field">
            <label htmlFor="project-stage">Stage</label>
            <select
              id="project-stage"
              value={stage}
              onChange={(event) => setStage(event.target.value as ProjectStage)}
            >
              {PROJECT_STAGES.map((candidate) => (
                <option key={candidate} value={candidate}>
                  {PROJECT_STAGE_LABELS[candidate]}
                </option>
              ))}
            </select>
            <span className="hint">
              Stage describes the project itself; planning tasks and workstreams keep their own execution
              state.
            </span>
          </div>

          {managing ? (
            <>
              <div className="project-overview-stats" aria-label="Project summary">
                <span>
                  <strong>{repositories.length}</strong> repositor{repositories.length === 1 ? "y" : "ies"}
                </span>
                <span>
                  <strong>{managing.taskCount ?? 0}</strong> planning task
                  {(managing.taskCount ?? 0) === 1 ? "" : "s"}
                </span>
                <span>
                  <strong>{activeWorkstreams}</strong> active workstream
                  {activeWorkstreams === 1 ? "" : "s"}
                </span>
              </div>

              <div className="project-repo-head">
                <span className="section-title">Repositories</span>
                <span className="count">{repositories.length}</span>
              </div>
              <div className="project-repo-list">
                {repositories.length === 0 && (
                  <div className="empty-note">
                    No repositories yet. A project needs at least one before it can run a task.
                  </div>
                )}
                {repositories.map((repo) => (
                  <div className="project-repo-row" key={repo.id}>
                    <span className="row-icon">
                      <I.IconBranch size={14} />
                    </span>
                    <span className="project-repo-body">
                      <span className="project-repo-name">{repo.name}</span>
                      <span className="project-repo-sub">
                        {repositorySummary(repo.remoteUrl)} · base <span className="mono">{repo.defaultBranch}</span>
                      </span>
                      <span className="project-repo-meta">
                        {repo.workstreamCount} workstream{repo.workstreamCount === 1 ? "" : "s"}
                        {repo.activeWorkstreams > 0 ? ` · ${repo.activeWorkstreams} active` : ""}
                      </span>
                    </span>
                    <button
                      className="btn tiny"
                      disabled={busy || repo.workstreamCount > 0}
                      title={
                        repo.workstreamCount > 0
                          ? "This repository has workstreams; archive or move that work before removing it."
                          : "Remove this repository from the project"
                      }
                      onClick={() => void removeRepository(repo.id)}
                    >
                      Remove
                    </button>
                  </div>
                ))}
              </div>

              <div className="project-repo-assign">
                <div className="section-title">Assign an existing repository</div>
                {assignable.length === 0 ? (
                  <div className="empty-note">
                    Every repository already belongs to this project. Add a new checkout below instead.
                  </div>
                ) : (
                  <>
                    <div className="field-row">
                      <select
                        aria-label="Repository to assign"
                        value={assignRepoId}
                        onChange={(event) => setAssignRepoId(event.target.value)}
                      >
                        <option value="">Choose a repository from another project…</option>
                        {assignable.map(({ repo, project }) => (
                          <option key={repo.id} value={repo.id}>
                            {repo.name} — {project.name} · {repo.workstreamCount} workstream
                            {repo.workstreamCount === 1 ? "" : "s"}
                          </option>
                        ))}
                      </select>
                      <button
                        className="btn"
                        disabled={busy || !assignRepoId}
                        onClick={() => void assignRepository()}
                      >
                        Assign
                      </button>
                    </div>
                    <span className="hint">
                      The repository&apos;s workstreams move with it. Planning links that only exist in the old
                      project are cleared, and an imported project is removed once the move leaves it empty.
                    </span>
                  </>
                )}
              </div>

              <div className="project-repo-add">
                <div className="section-title">Add repository</div>
                <div className="field-row">
                  <div className="field">
                    <label htmlFor="repo-name">Name</label>
                    <input
                      id="repo-name"
                      value={newRepo.name}
                      placeholder="Optional — derived from the remote"
                      onChange={(event) => setNewRepo({ ...newRepo, name: event.target.value })}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="repo-branch">Default branch</label>
                    <input
                      id="repo-branch"
                      value={newRepo.defaultBranch}
                      placeholder="main"
                      onChange={(event) => setNewRepo({ ...newRepo, defaultBranch: event.target.value })}
                    />
                  </div>
                </div>
                <div className="field">
                  <label htmlFor="repo-remote">Remote URL or local checkout</label>
                  <input
                    id="repo-remote"
                    value={newRepo.remoteUrl}
                    placeholder="git@github.com:acme/checkout.git or /path/to/checkout"
                    onChange={(event) => setNewRepo({ ...newRepo, remoteUrl: event.target.value })}
                  />
                </div>
                <div className="project-repo-add-foot">
                  <span className="hint">
                    The mirror is cloned now, so an unreachable remote (or missing local path) fails here instead of on
                    the first task.
                  </span>
                  <button className="btn" disabled={busy} onClick={() => void addRepository()}>
                    <I.IconPlus size={13} />
                    Add repository
                  </button>
                </div>
              </div>

            </>
          ) : (
            <div className="project-repo-add">
              <div className="section-title">First repository</div>
              <div className="hint">Optional — you can add repositories later from the project settings.</div>
              <div className="field-row">
                <div className="field">
                  <label htmlFor="first-repo-name">Name</label>
                  <input
                    id="first-repo-name"
                    value={firstRepo.name}
                    placeholder="Optional — derived from the remote"
                    onChange={(event) => setFirstRepo({ ...firstRepo, name: event.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="first-repo-branch">Default branch</label>
                  <input
                    id="first-repo-branch"
                    value={firstRepo.defaultBranch}
                    placeholder="main"
                    onChange={(event) => setFirstRepo({ ...firstRepo, defaultBranch: event.target.value })}
                  />
                </div>
              </div>
              <div className="field">
                <label htmlFor="first-repo-remote">Remote URL or local checkout</label>
                <input
                  id="first-repo-remote"
                  value={firstRepo.remoteUrl}
                  placeholder="git@github.com:acme/checkout.git or /path/to/checkout"
                  onChange={(event) => setFirstRepo({ ...firstRepo, remoteUrl: event.target.value })}
                />
              </div>
            </div>
          )}

        </div>

        <div className="modal-foot">
          <button className="btn" onClick={close} disabled={busy}>
            {managing ? "Close" : "Cancel"}
          </button>
          {managing ? (
            <button className="btn primary" disabled={busy} onClick={() => void saveProject()}>
              {busy ? "Saving…" : "Save project"}
            </button>
          ) : (
            <button className="btn primary" disabled={busy} onClick={() => void create()}>
              {busy ? "Creating…" : "Create project"}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
