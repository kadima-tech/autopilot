import { useEffect, useMemo, useRef, useState } from "react";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

/**
 * Project tabs double as the project filter surface.
 *
 * Order is explicit (dragged or Alt+←/→), organisations are multi-select, and
 * "active" comes from the server so a project with open Conductor workspaces is
 * visible before Autopilot has any workstreams for it.
 */
export function ProjectTabs({ state }: { state: UiState }) {
  const [filterOpen, setFilterOpen] = useState(false);
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const [dragOverId, setDragOverId] = useState<string | null>(null);
  const filterRef = useRef<HTMLDivElement | null>(null);

  const visible = store.visibleProjects();
  const filters = state.projectFilters;

  const organizations = useMemo(() => {
    const counts = new Map<string, number>();
    for (const project of state.projects) {
      const org = project.organization ?? "Local";
      counts.set(org, (counts.get(org) ?? 0) + 1);
    }
    return [...counts.entries()].sort((a, b) => a[0].localeCompare(b[0]));
  }, [state.projects]);

  const activeFilterCount =
    (filters.organizations.length > 0 ? 1 : 0) + (filters.activeOnly ? 1 : 0) + (filters.query.trim() ? 1 : 0);

  useEffect(() => {
    if (!filterOpen) return;
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Element | null;
      if (filterRef.current?.contains(event.target as Node)) return;
      if (target?.closest(".project-filter-btn")) return;
      setFilterOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setFilterOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [filterOpen]);

  const moveByKeyboard = (projectId: string, direction: -1 | 1) => {
    const index = visible.findIndex((project) => project.id === projectId);
    const target = visible[index + direction];
    if (!target) return;
    store.reorderProject(projectId, target.id, direction > 0);
  };

  const dropOn = (targetId: string) => {
    if (!draggingId || draggingId === targetId) return;
    const from = visible.findIndex((project) => project.id === draggingId);
    const to = visible.findIndex((project) => project.id === targetId);
    if (from < 0 || to < 0) return;
    store.reorderProject(draggingId, targetId, from < to);
  };

  return (
    <div className="project-tabs">
      <nav className="tabs" aria-label="Projects">
        <button
          className="tab"
          data-active={state.projectId === "all"}
          onClick={() => store.set({ projectId: "all" })}
          title="Show work across the visible projects"
        >
          All Work
        </button>

        {visible.map((project) => {
          const organization = project.organization ?? "Local";
          const repositories = project.repositories ?? [];
          const repositoryCount = project.repositoryCount ?? repositories.length;
          return (
            <button
              key={project.id}
              className="tab project-tab"
              data-active={state.projectId === project.id}
              data-dragging={draggingId === project.id}
              data-drop-target={dragOverId === project.id && draggingId !== project.id}
              draggable
              onClick={() => store.set({ projectId: project.id })}
              onDragStart={(event) => {
                setDraggingId(project.id);
                event.dataTransfer.effectAllowed = "move";
                event.dataTransfer.setData("text/plain", project.id);
              }}
              onDragOver={(event) => {
                event.preventDefault();
                event.dataTransfer.dropEffect = "move";
                setDragOverId(project.id);
              }}
              onDragLeave={() => setDragOverId((current) => (current === project.id ? null : current))}
              onDrop={(event) => {
                event.preventDefault();
                dropOn(project.id);
                setDraggingId(null);
                setDragOverId(null);
              }}
              onDragEnd={() => {
                setDraggingId(null);
                setDragOverId(null);
              }}
              onKeyDown={(event) => {
                if (!event.altKey) return;
                if (event.key === "ArrowLeft") {
                  event.preventDefault();
                  moveByKeyboard(project.id, -1);
                }
                if (event.key === "ArrowRight") {
                  event.preventDefault();
                  moveByKeyboard(project.id, 1);
                }
              }}
              title={[
                organization,
                repositoryCount > 0
                  ? `${repositoryCount} repositor${repositoryCount === 1 ? "y" : "ies"}: ${repositories
                      .map((repo) => repo.name)
                      .join(", ")}`
                  : "No repositories yet",
                project.source === "conductor"
                  ? `${project.openWorkspaces} open / ${project.totalWorkspaces} Conductor workspaces`
                  : null,
                project.activeWorkstreams > 0 ? `${project.activeWorkstreams} active workstream(s)` : null,
                "Drag to reorder · Alt+←/→ moves",
              ]
                .filter(Boolean)
                .join("\n")}
            >
              <span className={`dot ${project.active ? "active" : ""}`} />
              <span className="tab-name">{project.name}</span>
              {project.openWorkspaces > 0 && <span className="tab-count">{project.openWorkspaces}</span>}
            </button>
          );
        })}

        {visible.length === 0 && <span className="tabs-empty">No projects match these filters.</span>}
      </nav>

      <div className="project-controls">
        {state.projectId !== "all" ? (
          <button
            className="btn project-manage-btn"
            onClick={() => store.set({ projectDialogOpen: true, projectManageId: state.projectId })}
            title="Manage this project and its repositories"
            aria-label="Manage project"
          >
            <I.IconSettings size={13} />
          </button>
        ) : null}
        <button
          className="btn project-new-btn"
          onClick={() => store.set({ projectDialogOpen: true, projectManageId: null })}
          title="Create a project"
          aria-label="New project"
        >
          <I.IconPlus size={13} />
        </button>
        <button
          className="btn project-filter-btn"
          data-active={activeFilterCount > 0}
          onClick={() => setFilterOpen((open) => !open)}
          title="Filter and organize project tabs"
          aria-label="Filter projects"
          aria-expanded={filterOpen}
        >
          <I.IconFilter size={13} />
          {activeFilterCount > 0 && <span className="count attention">{visible.length}</span>}
        </button>
      </div>

      {filterOpen && (
        <div className="project-filter" role="dialog" aria-label="Filter projects" ref={filterRef}>
          <div className="project-filter-head">
            <span>Filter projects</span>
            {activeFilterCount > 0 ? (
              <button className="btn tiny" onClick={() => store.clearProjectFilters()}>
                Clear
              </button>
            ) : null}
          </div>

          <input
            autoFocus
            value={filters.query}
            placeholder="Find a project or organization…"
            aria-label="Find a project"
            onChange={(event) => store.setProjectFilters({ query: event.target.value })}
          />

          <label className="filter-toggle">
            <input
              type="checkbox"
              checked={filters.activeOnly}
              onChange={(event) => store.setProjectFilters({ activeOnly: event.target.checked })}
            />
            <span>
              Only projects I&apos;m actively working on
              <span className="hint">Open Conductor workspaces or in-flight Autopilot work.</span>
            </span>
          </label>

          <div className="filter-section">
            <span className="section-title">Organizations</span>
            {organizations.length === 0 ? (
              <div className="empty-note">No projects yet.</div>
            ) : (
              <div className="org-list">
                {organizations.map(([organization, count]) => {
                  const selected = filters.organizations.includes(organization);
                  return (
                    <button
                      key={organization}
                      className="org-chip"
                      data-active={selected}
                      onClick={() => store.toggleOrganization(organization)}
                      aria-pressed={selected}
                    >
                      <span className="org-check">{selected ? <I.IconCheck size={11} /> : null}</span>
                      <span className="grow">{organization}</span>
                      <span className="org-count">{count}</span>
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          <div className="project-filter-foot">
            <span>
              {visible.length} of {state.projects.length} projects
            </span>
            <span className="hint">Select more than one organization to show them together.</span>
          </div>
        </div>
      )}
    </div>
  );
}
