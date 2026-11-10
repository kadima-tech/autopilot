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

/** The three review groups in the editor rail, plus the finished work. */
export type DesignWorkspaceGroup = "needs_you" | "designing" | "in_review" | "recent";

export const DESIGN_WORKSPACE_GROUP_LABELS: Record<DesignWorkspaceGroup, string> = {
  needs_you: "Needs you",
  designing: "Designing",
  in_review: "In review",
  recent: "Recent",
};

export function designWorkspaceGroup(task: ProjectTaskSummary): DesignWorkspaceGroup {
  if (task.design?.awaitingGate) return "needs_you";
  if (task.status === "done" || task.status === "cancelled") return "recent";
  if (task.status === "in_review") return "in_review";
  return "designing";
}

export function groupDesignWorkspaceTasks(tasks: ProjectTaskSummary[]): Array<{
  key: DesignWorkspaceGroup;
  label: string;
  tasks: ProjectTaskSummary[];
}> {
  const groups: Record<DesignWorkspaceGroup, ProjectTaskSummary[]> = {
    needs_you: [],
    designing: [],
    in_review: [],
    recent: [],
  };
  for (const task of tasks) groups[designWorkspaceGroup(task)].push(task);
  return (Object.keys(groups) as DesignWorkspaceGroup[]).map(key => ({
    key,
    label: DESIGN_WORKSPACE_GROUP_LABELS[key],
    tasks: groups[key],
  }));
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
    <div className="design-run-settings-head"><I.IconTerminal size={13} /><span>Next run</span></div>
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

function statusTone(task: ProjectTaskSummary): string {
  if (task.design?.awaitingGate) return "amber";
  if (task.status === "done") return "green";
  if (task.status === "in_review") return "violet";
  if (task.status === "cancelled") return "dim";
  return "blue";
}

function designRowMeta(task: ProjectTaskSummary): string {
  const status = task.design?.awaitingGate === "g2" ? "Pick a design"
    : task.design?.awaitingGate ? "Needs your feedback"
      : task.status.replaceAll("_", " ");
  return `${status} · ${task.design ? DESIGN_STAGE_LABELS[task.design.stage] : "Not started"}`;
}

function DesignGroup({
  label, count, open, attention, onToggle, children,
}: {
  label: string; count: number; open: boolean; attention?: boolean; onToggle: () => void; children: React.ReactNode;
}) {
  return <section className="group">
    <button className="group-head" data-open={open} aria-expanded={open} onClick={onToggle}>
      <span className="chev"><I.IconChevron size={13} /></span>
      <span className="label">{label}</span>
      {count > 0 ? <span className={`count${attention ? " attention" : ""}`}>{count}</span> : null}
    </button>
    {open ? <div className="rows">{children}</div> : null}
  </section>;
}

export function DesignWorkspace({ state }: { state: UiState }) {
  const [query, setQuery] = useState("");
  const [openGroups, setOpenGroups] = useState<Record<DesignWorkspaceGroup, boolean>>({
    needs_you: true, designing: true, in_review: true, recent: false,
  });
  const [harnessesOpen, setHarnessesOpen] = useState(false);
  const [navCollapsed, setNavCollapsed] = useState(false);
  const tasks = designWorkspaceTasks(state, query);
  const groups = groupDesignWorkspaceTasks(tasks);
  const task = tasks.find(task => task.id === state.designTaskId) ?? tasks[0] ?? null;
  const online = state.runtimes.filter(runtime => runtime.status === "online").length;
  const installedHarnesses = state.harnesses.filter(harness => harness.installed).length;
  useEffect(() => { if (!state.projectTasksLoaded) void store.refreshProjectTasks(); }, [state.projectTasksLoaded]);

  const toggleGroup = (key: DesignWorkspaceGroup) => {
    setOpenGroups(current => ({ ...current, [key]: !current[key] }));
  };

  return <div className="design-studio" data-nav-collapsed={navCollapsed}>
    <aside className="design-studio-nav sidebar" aria-label="Design tickets">
      <div className="sidebar-head">
        <span className="sidebar-title">Workspace</span>
        <button className="icon-btn" aria-label={navCollapsed ? "Expand sidebar" : "Collapse sidebar"} title={navCollapsed ? "Expand sidebar" : "Collapse sidebar"}
          aria-pressed={navCollapsed} onClick={() => setNavCollapsed(collapsed => !collapsed)}>
          <I.IconPanel size={15} />
        </button>
      </div>
      <label className="search">
        <I.IconSearch size={14} />
        <input aria-label="Search designs" placeholder="Find anything…" value={query} onChange={event => setQuery(event.target.value)} />
      </label>
      <button className="btn primary sidebar-new-task" onClick={() => store.set({ designNew: true })}>
        <I.IconPlus size={13} /> New design
      </button>

      <div className="sidebar-scroll">
        {groups.filter(group => group.tasks.length > 0).map(group => <DesignGroup key={group.key} label={group.label} count={group.tasks.length}
          open={openGroups[group.key]} attention={group.key === "needs_you"} onToggle={() => toggleGroup(group.key)}>
          {group.tasks.map(item => <div key={item.id} className="row" role="button" tabIndex={0}
            data-selected={item.id === task?.id} data-attention={item.design?.awaitingGate ?? undefined}
            aria-current={item.id === task?.id ? "page" : undefined}
            onClick={() => store.openDesignTask(item.id)}
            onKeyDown={event => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                store.openDesignTask(item.id);
              }
            }}>
            <span className={`status-dot ${statusTone(item)}`} />
            <span className="row-body">
              <span className="row-title">{item.title.replace(/^Design:\s*/, "")}</span>
              <span className="row-sub">{designRowMeta(item)}</span>
            </span>
          </div>)}
        </DesignGroup>)}

        {!tasks.length ? <p className="empty-note">{state.projectTasksLoaded ? (query ? "No matching designs." : "No designs in this view yet.") : "Loading designs…"}</p> : null}
        <section className="group harnesses">
          <button className="group-head" data-open={harnessesOpen} aria-expanded={harnessesOpen} onClick={() => setHarnessesOpen(open => !open)}>
            <span className="chev"><I.IconChevron size={13} /></span>
            <span className="label">Harnesses</span>
            {installedHarnesses > 0 ? <span className="count">{installedHarnesses}</span> : null}
          </button>
          {harnessesOpen ? <div className="design-harness-panel"><DesignRunSettings state={state} task={task} /></div> : null}
        </section>
      </div>

      <div className="sidebar-foot">
        <span className="status-dot green" style={{ marginTop: 0 }} />
        <span className="grow">{online} runtime{online === 1 ? "" : "s"} connected</span>
      </div>
    </aside>

    <main className="design-studio-main">
      {task ? <>
        {task.design ? <DesignReview key={task.design.reviewId} reviewId={task.design.reviewId} revision={state.designVersion} ticket={task}
          onChanged={() => { void store.refreshProjectTasks(); if (task.designForTaskId) store.invalidateProjectTask(task.designForTaskId); }} />
          : <div className="design-studio-empty">
            <header className="detail-head">
              <div className="detail-title-row">
                <div className="grow">
                  <div className="detail-title">{task.title.replace(/^Design:\s*/, "")}</div>
                  <div className="detail-sub">
                    <span className="pill">No design review</span>
                    {task.designForTaskTitle ? <span>For “{task.designForTaskTitle}”</span> : null}
                    <select aria-label="Design ticket status" value={task.status} onChange={event => void store.reorderProjectTask(task.id, event.target.value as typeof task.status, undefined, undefined, "status_edit")}>{PROJECT_TASK_STATUSES.map(status => <option key={status} value={status}>{status.replaceAll("_", " ")}</option>)}</select>
                    <button className="btn tiny" onClick={() => store.set({ projectTaskEditId: task.id })}>Edit ticket</button>
                    {task.designForTaskId ? <button className="btn tiny" onClick={() => store.openProjectTask(task.designForTaskId!)}>Feature ticket <I.IconArrowRight size={11} /></button> : null}
                  </div>
                </div>
              </div>
            </header>
            <div className="design-workspace-empty">
              <I.IconSparkles size={30} />
              <h2>{task.title.replace(/^Design:\s*/, "")}</h2>
              <p>No design review is attached yet. Start the design to let an agent work out the brief and the first four options.</p>
              <button className="btn primary" onClick={() => void store.startDesignTicket(task.id)}>Start design</button>
            </div>
          </div>}
      </> : <div className="design-workspace-empty">
        <I.IconSparkles size={30} />
        <h1>Give the idea room to take shape.</h1>
        <p>Talk the brief through with the design agent, then compare four visual designs in the canvas beside it. Picking one hands it to engineering.</p>
        <button className="btn primary" onClick={() => store.set({ designNew: true })}>Create a design</button>
      </div>}
      {state.boardError ? <div className="banner" role="alert">{state.boardError}</div> : null}
    </main>
  </div>;
}
