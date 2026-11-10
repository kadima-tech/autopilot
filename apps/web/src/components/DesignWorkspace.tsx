import { useEffect, useState } from "react";
import {
  DESIGN_STAGE_LABELS,
  PROJECT_TASK_STATUSES,
  type DesignCapabilityView,
  type ProjectTaskSummary,
} from "@autopilot/contracts";
import { fetchDesignCapabilities } from "../lib/api";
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

/**
 * Harness and model choice for the next design turn.
 *
 * Design has no terminal, but it does have the same runtime capacity as
 * engineering. Putting the choice beside the ticket list means a reviewer can
 * see which agent will draw the next iteration before they send a message.
 */
function DesignRunSettings({ state, task }: { state: UiState; task: ProjectTaskSummary | null }) {
  const projectId = task?.projectId ?? (state.projectId === "all" ? null : state.projectId);
  const [capabilities, setCapabilities] = useState<DesignCapabilityView | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!projectId) { setCapabilities(null); return; }
    let cancelled = false;
    void fetchDesignCapabilities(projectId).then(result => {
      if (cancelled) return;
      if (result.ok && result.capabilities) { setCapabilities(result.capabilities); setError(null); }
      else setError(result.error ?? "Could not read the project harnesses.");
    });
    return () => { cancelled = true; };
  }, [projectId]);

  const mode = task?.design?.mode ?? null;
  const ready = (capabilities?.harnesses ?? []).filter(harness =>
    harness.status === "ready" && harness.allowed && (!mode || harness.modes.includes(mode)));
  const selected = ready.some(harness => harness.adapter === state.designHarness) ? (state.designHarness ?? "") : "";

  return <section className="design-run-settings" aria-label="Design harnesses">
    <div className="design-run-settings-head"><I.IconTerminal size={13} /><span>Harnesses</span></div>
    <label className="field"><span>Agent harness</span>
      <select aria-label="Design harness" value={selected} onChange={event => store.set({ designHarness: event.target.value })}>
        <option value="">Project default</option>
        {ready.map(harness => <option key={harness.adapter} value={harness.adapter}>{harness.name}</option>)}
      </select>
    </label>
    <label className="field"><span>Model</span>
      <input aria-label="Design model" value={state.designModel ?? ""} placeholder={selected || "project default"} onChange={event => store.set({ designModel: event.target.value })} />
    </label>
    {ready.length > 0 ? <ul className="design-harness-list">
      {ready.map(harness => <li key={harness.adapter}>
        <span className="status-dot green" />
        <span className="grow">{harness.name}</span>
        <span className="faint">{harness.modes.length} mode{harness.modes.length === 1 ? "" : "s"}</span>
      </li>)}
    </ul> : <p className="hint">{projectId ? "No ready harness assigned to this project. Set one up in Project → Harnesses." : "Open a design ticket to see its harnesses."}</p>}
    {error ? <p className="design-run-error">{error}</p> : null}
  </section>;
}

export function DesignWorkspace({ state }: { state: UiState }) {
  const [query, setQuery] = useState("");
  const tasks = designWorkspaceTasks(state, query);
  const task = tasks.find(task => task.id === state.designTaskId) ?? tasks[0] ?? null;
  useEffect(() => { if (!state.projectTasksLoaded) void store.refreshProjectTasks(); }, [state.projectTasksLoaded]);

  return <div className="design-studio">
    <aside className="design-studio-nav" aria-label="Design tickets">
      <div className="design-studio-nav-head">
        <span><I.IconSparkles size={15} /> Design tickets</span>
        <button className="icon-btn" aria-label="New design" title="New design" onClick={() => store.set({ designNew: true })}><I.IconPlus size={15} /></button>
      </div>
      <label className="design-workspace-search"><I.IconSearch size={13} /><input aria-label="Search designs" value={query} placeholder="Find a design…" onChange={event => setQuery(event.target.value)} /></label>
      <div className="design-studio-list">
        {tasks.map(item => <button key={item.id} className="design-studio-ticket" data-active={item.id === task?.id} aria-pressed={item.id === task?.id} onClick={() => store.openDesignTask(item.id)}>
          <span className="design-studio-ticket-meta"><span className={`status-dot ${item.design?.awaitingGate ? "amber" : item.status === "done" ? "green" : item.status === "in_review" ? "violet" : "blue"}`} />{item.design?.awaitingGate === "g2" ? "Pick a design" : item.design?.awaitingGate ? "Needs your feedback" : item.status.replaceAll("_", " ")}</span>
          <strong>{item.title.replace(/^Design:\s*/, "")}</strong>
          <span className="hint">{state.projects.find(project => project.id === item.projectId)?.name}{item.design ? ` · ${DESIGN_STAGE_LABELS[item.design.stage]}` : ""}</span>
        </button>)}
        {!tasks.length ? <p className="empty-note">{!state.projectTasksLoaded ? "Loading designs…" : query ? "No matching designs." : "No designs in this view yet."}</p> : null}
      </div>
      <DesignRunSettings state={state} task={task} />
      <button className="btn" onClick={() => store.set({ designNew: true })}><I.IconPlus size={13} /> New design</button>
    </aside>

    <main className="design-studio-main">
      {task ? <>
        <div className="design-workspace-context"><span>DESIGN STUDIO</span><span className="grow" />
          <span className="hint">{task.designForTaskTitle ? `For ${task.designForTaskTitle}` : ""}</span>
          <select aria-label="Design ticket status" value={task.status} onChange={event => void store.reorderProjectTask(task.id, event.target.value as typeof task.status)}>{PROJECT_TASK_STATUSES.map(status => <option key={status} value={status}>{status.replaceAll("_", " ")}</option>)}</select>
          <button className="btn tiny" onClick={() => store.set({ projectTaskEditId: task.id })}>Edit ticket</button>
          {task.designForTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(task.designForTaskId!)}>Feature ticket <I.IconArrowRight size={11} /></button> : null}
        </div>
        {task.design ? <DesignReview key={task.design.reviewId} reviewId={task.design.reviewId} revision={state.designVersion}
          onChanged={() => { void store.refreshProjectTasks(); if (task.designForTaskId) store.invalidateProjectTask(task.designForTaskId); }} />
          : <div className="design-workspace-empty"><I.IconSparkles size={30} /><h2>{task.title}</h2><p>No design review is attached yet. Start the design to let an agent work out the brief and the first four options.</p><button className="btn primary" onClick={() => void store.startDesignTicket(task.id)}>Start design</button></div>}
      </> : <div className="design-workspace-empty"><I.IconSparkles size={30} /><h1>Give the idea room to take shape.</h1><p>Talk the brief through with the design agent, then compare four visual designs in a separate review tab. Picking one hands it to engineering.</p><button className="btn primary" onClick={() => store.set({ designNew: true })}>Create a design</button></div>}
      {state.boardError ? <div className="banner" role="alert">{state.boardError}</div> : null}
    </main>
  </div>;
}
