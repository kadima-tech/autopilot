import { useMemo } from "react";
import {
  PROJECT_STAGES,
  PROJECT_STAGE_LABELS,
  type ProjectStage,
  type ProjectView,
} from "@autopilot/contracts";
import { relativeTime } from "../lib/api";
import { store, type UiState } from "../lib/store";
import { ProjectStageBadge } from "./ProjectStageBadge";
import * as I from "./icons";

type StageFilter = ProjectStage | "all";

function stageHint(stage: ProjectStage): string {
  switch (stage) {
    case "concept":
      return "Ideas worth keeping";
    case "planning":
      return "Being shaped";
    case "active":
      return "In flight";
    case "maintenance":
      return "Shipped and tended";
    case "paused":
      return "On hold";
    case "archived":
      return "No longer active";
  }
}

function projectHaystack(project: ProjectView): string {
  return [
    project.name,
    project.slug,
    project.description ?? "",
    project.organization ?? "Local",
    ...(project.repositories ?? []).map((repo) => repo.name),
  ]
    .join(" ")
    .toLowerCase();
}

function stageCounts(projects: ProjectView[]): Record<ProjectStage, number> {
  const counts = Object.fromEntries(PROJECT_STAGES.map((stage) => [stage, 0])) as Record<ProjectStage, number>;
  for (const project of projects) counts[project.stage] += 1;
  return counts;
}

function ProjectCard({ project }: { project: ProjectView }) {
  const repositories = project.repositories ?? [];
  const activity = project.lastActiveAt
    ? `Active ${relativeTime(project.lastActiveAt)}`
    : project.updatedAt && project.updatedAt !== project.createdAt
      ? `Updated ${relativeTime(project.updatedAt)}`
      : project.createdAt
        ? `Created ${relativeTime(project.createdAt)}`
        : "No activity yet";
  const visibleRepos = repositories.slice(0, 3);

  return (
    <button
      className="project-card"
      data-stage={project.stage}
      onClick={() => store.openProject(project.id)}
      aria-label={`Open ${project.name}`}
    >
      <div className="project-card-top">
        <ProjectStageBadge stage={project.stage} />
        <span className="project-card-org">{project.organization ?? "Local"}</span>
      </div>

      <div className="project-card-title">{project.name}</div>
      <div className="project-card-description">
        {project.description?.trim() || "No description yet — open the project to add one."}
      </div>

      <div className="project-card-repos">
        {visibleRepos.length > 0 ? (
          visibleRepos.map((repo) => (
            <span className="project-repo-chip" key={repo.id} title={repo.remoteUrl ?? "Local only"}>
              <I.IconBranch size={10} />
              {repo.name}
            </span>
          ))
        ) : (
          <span className="project-repo-chip empty">No repositories</span>
        )}
        {repositories.length > visibleRepos.length ? (
          <span className="project-repo-chip more">+{repositories.length - visibleRepos.length}</span>
        ) : null}
      </div>

      <div className="project-card-metrics">
        <span title="Repositories in this project">
          <strong>{project.repositoryCount ?? repositories.length}</strong> repos
        </span>
        <span title="Planning tasks in this project">
          <strong>{project.taskCount ?? 0}</strong> tasks
        </span>
        <span title="Workstreams that are queued or in flight">
          <strong>{project.activeWorkstreams}</strong> active
        </span>
      </div>

      <div className="project-card-foot">
        <span>{activity}</span>
        <span className="project-card-open">
          Open
          <I.IconChevronRight size={11} />
        </span>
      </div>
    </button>
  );
}

/**
 * The total portfolio, grouped by lifecycle stage.
 *
 * The grouping is the point: a concept and a maintained product are both
 * projects, but they should not look like the same kind of work. Filtering and
 * search stay in the browser; the server owns the project rows themselves.
 */
export function ProjectsOverview({ state }: { state: UiState }) {
  const query = state.projectQuery ?? "";
  const stage = (state.projectStage ?? "all") as StageFilter;
  const projects = state.projects;
  const counts = useMemo(() => stageCounts(projects), [projects]);

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return projects.filter((project) => {
      if (stage !== "all" && project.stage !== stage) return false;
      return !needle || projectHaystack(project).includes(needle);
    });
  }, [projects, query, stage]);

  const groups = useMemo(
    () =>
      PROJECT_STAGES.map((candidate) => ({
        stage: candidate,
        projects: filtered.filter((project) => project.stage === candidate),
      })).filter((group) => group.projects.length > 0),
    [filtered],
  );

  const active = projects.filter((project) => project.stage === "active").length;
  const early = projects.filter((project) => project.stage === "concept" || project.stage === "planning").length;
  const repoCount = projects.reduce(
    (sum, project) => sum + (project.repositoryCount ?? project.repositories?.length ?? 0),
    0,
  );
  const activeWorkstreams = projects.reduce((sum, project) => sum + project.activeWorkstreams, 0);

  return (
    <div className="projects-view">
      <div className="projects-head">
        <div className="projects-title-block">
          <span className="projects-eyebrow">Portfolio</span>
          <h1 className="projects-title">Projects</h1>
          <span className="projects-sub">
            {projects.length} project{projects.length === 1 ? "" : "s"} · {active} active · {early} early stage
          </span>
        </div>

        <div className="projects-controls">
          <div className="board-search">
            <I.IconSearch size={13} />
            <input
              value={query}
              placeholder="Find a project or repository…"
              aria-label="Find a project"
              onChange={(event) => store.set({ projectQuery: event.target.value })}
            />
          </div>
          <button
            className="btn primary"
            onClick={() => store.set({ projectDialogOpen: true, projectManageId: null })}
          >
            <I.IconPlus size={13} />
            New project
          </button>
        </div>
      </div>

      <div className="project-portfolio-summary">
        <span>
          <strong>{repoCount}</strong> repositories
        </span>
        <span>
          <strong>{activeWorkstreams}</strong> active workstreams
        </span>
        <span>
          <strong>{projects.reduce((sum, project) => sum + (project.taskCount ?? 0), 0)}</strong> planning tasks
        </span>
      </div>

      <div className="project-stage-filters" role="tablist" aria-label="Filter projects by stage">
        <button
          role="tab"
          aria-selected={stage === "all"}
          data-active={stage === "all"}
          className="project-stage-filter"
          onClick={() => store.set({ projectStage: "all" })}
        >
          All
          <span className="count">{projects.length}</span>
        </button>
        {PROJECT_STAGES.map((candidate) => (
          <button
            key={candidate}
            role="tab"
            aria-selected={stage === candidate}
            data-active={stage === candidate}
            className={`project-stage-filter ${candidate}`}
            onClick={() => store.set({ projectStage: candidate })}
          >
            <span className={`stage-badge-dot ${candidate}`} />
            {PROJECT_STAGE_LABELS[candidate]}
            <span className="count">{counts[candidate]}</span>
          </button>
        ))}
      </div>

      {projects.length === 0 ? (
        <div className="projects-empty">
          <I.IconLayers size={18} />
          <div>
            <div>No projects yet.</div>
            <div className="hint">
              Create a project to collect its repositories, planning tasks, harnesses and rules in one place.
            </div>
          </div>
          <button
            className="btn"
            onClick={() => store.set({ projectDialogOpen: true, projectManageId: null })}
          >
            <I.IconPlus size={13} />
            New project
          </button>
        </div>
      ) : filtered.length === 0 ? (
        <div className="projects-empty">
          <I.IconSearch size={18} />
          <div>
            <div>No projects match this view.</div>
            <div className="hint">Clear the search or choose another stage.</div>
          </div>
          <button className="btn" onClick={() => store.set({ projectQuery: "", projectStage: "all" })}>
            Clear filters
          </button>
        </div>
      ) : (
        <div className="project-stage-groups">
          {groups.map((group) => (
            <section className="project-stage-group" key={group.stage} aria-label={PROJECT_STAGE_LABELS[group.stage]}>
              <div className="project-stage-group-head">
                <span className={`stage-badge-dot ${group.stage}`} />
                <span className="project-stage-group-title">{PROJECT_STAGE_LABELS[group.stage]}</span>
                <span className="count">{group.projects.length}</span>
                <span className="project-stage-group-hint">{stageHint(group.stage)}</span>
              </div>
              <div className="project-card-grid">
                {group.projects.map((project) => (
                  <ProjectCard key={project.id} project={project} />
                ))}
              </div>
            </section>
          ))}
        </div>
      )}
    </div>
  );
}
