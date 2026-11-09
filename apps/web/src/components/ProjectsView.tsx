import { useEffect } from "react";
import { store, type UiState } from "../lib/store";
import { ProjectDetail } from "./ProjectDetail";
import { ProjectsOverview } from "./ProjectsOverview";

/**
 * The portfolio surface.
 *
 * The list and the detail page share one top-level view so opening a project
 * keeps the project navigation in the same place as Engineering and Planning.
 * Planning tasks are control-plane data, loaded lazily like they are for the
 * board; the portfolio itself only needs the snapshot.
 */
export function ProjectsView({ state }: { state: UiState }) {
  const project = state.projectDetailId
    ? (state.projects.find((candidate) => candidate.id === state.projectDetailId) ?? null)
    : null;

  useEffect(() => {
    if (!state.projectTasksLoaded) void store.refreshProjectTasks();
  }, [state.projectTasksLoaded]);

  if (project) {
    return (
      <ProjectDetail
        state={state}
        project={project}
        initialTab={state.projectDetailTab ?? "overview"}
        focusReviewId={state.designReviewFocusId ?? null}
      />
    );
  }
  return <ProjectsOverview state={state} />;
}
