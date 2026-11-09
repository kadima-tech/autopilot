import { useEffect, useState } from "react";
import { DESIGN_STAGE_LABELS, PROJECT_TASK_STATUSES, type ProjectTaskSummary } from "@autopilot/contracts";
import { filterProjects, store, type UiState } from "../lib/store";
import { DesignReview } from "./DesignReview";
import * as I from "./icons";

export function designWorkspaceTasks(state: UiState, query = ""): ProjectTaskSummary[] {
  const projects = new Set(filterProjects(state.projects, state.projectFilters, state.workstreams).map(project => project.id));
  const needle = query.trim().toLowerCase();
  const priority = (task: ProjectTaskSummary) => task.design?.awaitingGate ? 0 : task.status === "in_progress" ? 1 : ["done", "cancelled"].includes(task.status) ? 3 : 2;
  return state.projectTasks.filter(task => task.kind === "design" && projects.has(task.projectId)
    && (state.projectId === "all" || task.projectId === state.projectId)
    && `${task.title} ${task.designForTaskTitle ?? ""}`.toLowerCase().includes(needle))
    .sort((a, b) => priority(a) - priority(b) || b.updatedAt.localeCompare(a.updatedAt));
}

export function DesignWorkspace({ state }: { state: UiState }) {
  const [query, setQuery] = useState("");
  const tasks = designWorkspaceTasks(state, query);
  const task = tasks.find(task => task.id === state.designTaskId) ?? tasks[0] ?? null;
  useEffect(() => { if (!state.projectTasksLoaded) void store.refreshProjectTasks(); }, [state.projectTasksLoaded]);
  return <div className="design-workspace">
    <aside className="design-workspace-nav" aria-label="Design tickets">
      <div className="design-workspace-nav-head"><span><I.IconSparkles size={15} /> Design</span><button className="icon-btn" aria-label="New design" title="New design" onClick={() => store.set({ designNew: true })}><I.IconPlus size={15} /></button></div>
      <label className="design-workspace-search"><I.IconSearch size={13} /><input aria-label="Search designs" value={query} placeholder="Find a design…" onChange={e => setQuery(e.target.value)} /></label>
      <div className="design-workspace-list">
        {tasks.map(item => <button key={item.id} className="design-workspace-ticket" data-active={item.id === task?.id} aria-pressed={item.id === task?.id} onClick={() => store.openDesignTask(item.id)}>
          <span className="design-workspace-ticket-meta"><span className={`status-dot ${item.design?.awaitingGate ? "amber" : item.status === "done" ? "green" : "blue"}`} />{item.design?.awaitingGate ? "Needs your feedback" : item.status.replaceAll("_", " ")}</span>
          <strong>{item.title.replace(/^Design:\s*/, "")}</strong>
          <span className="hint">{state.projects.find(project => project.id === item.projectId)?.name}{item.design ? ` · ${DESIGN_STAGE_LABELS[item.design.stage]}` : ""}</span>
        </button>)}
        {!tasks.length ? <p className="empty-note">{!state.projectTasksLoaded ? "Loading designs…" : query ? "No matching designs." : "No designs in this view yet."}</p> : null}
      </div>
      <button className="btn" onClick={() => store.set({ designNew: true })}><I.IconPlus size={13} /> New design</button>
    </aside>
    <main className="design-workspace-canvas">
      {task ? <>
        <div className="design-workspace-context"><span>DESIGN STUDIO</span><span className="grow" />
          <select aria-label="Design ticket status" value={task.status} onChange={event => void store.reorderProjectTask(task.id, event.target.value as typeof task.status)}>{PROJECT_TASK_STATUSES.map(status => <option key={status} value={status}>{status.replaceAll("_", " ")}</option>)}</select>
          <button className="btn tiny" onClick={() => store.set({ projectTaskEditId: task.id })}>Edit ticket</button>
          {task.designForTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(task.designForTaskId!)}>Feature ticket <I.IconArrowRight size={11} /></button> : null}
        </div>
        {task.design ? <DesignReview key={task.design.reviewId} reviewId={task.design.reviewId} revision={state.designVersion}
          onChanged={() => { void store.refreshProjectTasks(); if (task.designForTaskId) store.invalidateProjectTask(task.designForTaskId); }} />
          : <div className="design-workspace-empty"><h2>{task.title}</h2><p>No design review is attached. Start the design to continue.</p><button className="btn primary" onClick={() => void store.startDesignTicket(task.id)}>Start design</button></div>}
      </> : <div className="design-workspace-empty"><I.IconSparkles size={30} /><h1>Give the idea room to take shape.</h1><p>Explore directions, review the designs, and refine the details together. Your current outputs and every iteration live here.</p><button className="btn primary" onClick={() => store.set({ designNew: true })}>Create a design</button></div>}
      {state.boardError ? <div className="banner" role="alert">{state.boardError}</div> : null}
    </main>
  </div>;
}
