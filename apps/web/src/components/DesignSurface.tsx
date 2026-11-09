import { useEffect } from "react";
import {
  DESIGN_INTENT_LABELS,
  DESIGN_STAGE_LABELS,
  type ProjectTaskSummary,
  type ProjectView,
} from "@autopilot/contracts";
import { relativeTime } from "../lib/api";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

function stageLabel(task: ProjectTaskSummary): string {
  if (!task.design) return "Not started";
  const gate = task.design.awaitingGate ? ` · ${task.design.awaitingGate.toUpperCase()} pending` : "";
  return `${DESIGN_STAGE_LABELS[task.design.stage]}${gate}`;
}

function statusTone(task: ProjectTaskSummary): string {
  if (task.status === "done") return "green";
  if (task.status === "cancelled") return "dim";
  if (task.design?.awaitingGate) return "amber";
  if (task.status === "in_progress") return "amber";
  return "dim";
}

/**
 * The project Design surface.
 *
 * It is not a second board or a second review store: it is a filtered index
 * over the same ticket data (kind = design) plus the pinned specs attached to
 * implementation tickets, with links into the dedicated Design workspace.
 */
export function DesignSurface({ state, project }: { state: UiState; project: ProjectView }) {
  useEffect(() => {
    if (!state.projectTasksLoaded) void store.refreshProjectTasks();
  }, [state.projectTasksLoaded]);

  const tasks = state.projectTasks.filter((task) => task.projectId === project.id);
  const designTickets = tasks.filter((task) => task.kind === "design");
  const pinnedSpecs = tasks.filter((task) => task.kind === "feature" && task.designSpecSummary);
  const awaitingGate = designTickets.filter((task) => task.design?.awaitingGate).length;

  return (
    <div className="design-surface">
      <header className="design-surface-head">
        <div>
          <h2 className="design-surface-title">
            <I.IconSparkles size={15} />
            Design
          </h2>
          <p className="hint">
            Review the current designs, explore earlier iterations, and give feedback in the Design workspace.
          </p>
        </div>
        <button className="btn primary" onClick={() => store.set({ view: "design", projectId: project.id })}>Open Design <I.IconArrowRight size={12} /></button>
      </header>

      <div className="design-surface-metrics">
        <div className="design-surface-metric">
          <span className="design-surface-metric-value">{designTickets.length}</span>
          <span className="design-surface-metric-label">design tickets</span>
        </div>
        <div className="design-surface-metric">
          <span className="design-surface-metric-value">{awaitingGate}</span>
          <span className="design-surface-metric-label">waiting on a gate</span>
        </div>
        <div className="design-surface-metric">
          <span className="design-surface-metric-value">{pinnedSpecs.length}</span>
          <span className="design-surface-metric-label">pinned specs</span>
        </div>
      </div>

      <section className="design-surface-panel">
        <div className="task-page-panel-head">
          <span>Design tickets</span>
          <span className="count">{designTickets.length}</span>
          <span className="grow" />
          <span className="hint">Same board, same statuses. Set Needs design on a feature ticket to add one.</span>
        </div>
        {!state.projectTasksLoaded ? (
          <div className="empty-note">Loading design tickets…</div>
        ) : designTickets.length === 0 ? (
          <div className="design-surface-empty">
            <I.IconLayers size={22} />
            <p>No design tickets for this project.</p>
            <p className="hint">
              Open a feature ticket, turn on <strong>Needs design</strong>, and its one linked design
              ticket appears here and on the planning board.
            </p>
          </div>
        ) : (
          <div className="design-review-list">
            {designTickets.map((task) => (
              <button
                className="design-review-row"
                key={task.id}
                onClick={() => store.openProjectTask(task.id)}
              >
                <span className={`status-dot ${statusTone(task)}`} />
                <span className="design-review-row-main">
                  <span className="design-review-row-title">{task.title}</span>
                  <span className="design-review-row-meta">
                    {task.design ? DESIGN_INTENT_LABELS[task.design.intent] : "Design"} ·{" "}
                    {task.design?.mode ?? "mode not set"}
                    {task.designForTaskTitle ? ` · serves ${task.designForTaskTitle}` : ""}
                  </span>
                </span>
                <span className="tag">{stageLabel(task)}</span>
                <span className="faint">{relativeTime(task.updatedAt)}</span>
                <I.IconChevronRight size={11} />
              </button>
            ))}
          </div>
        )}
      </section>

      <section className="design-surface-panel">
        <div className="task-page-panel-head">
          <span>Pinned specs</span>
          <span className="count">{pinnedSpecs.length}</span>
        </div>
        {pinnedSpecs.length === 0 ? (
          <div className="design-surface-empty compact">
            <p className="hint">
              No spec is pinned yet. G3 pins the approved spec and attaches it to the implementation
              ticket.
            </p>
          </div>
        ) : (
          <div className="design-review-list">
            {pinnedSpecs.map((task) => (
              <button
                className="design-review-row"
                key={task.id}
                onClick={() => store.openProjectTask(task.id)}
              >
                <span className="status-dot green" />
                <span className="design-review-row-main">
                  <span className="design-review-row-title">
                    {task.designSpecSummary?.title ?? "Pinned design spec"}
                  </span>
                  <span className="design-review-row-meta">
                    v{task.designSpecSummary?.version} · {task.designSpecSummary?.mode} · attached to {task.title}
                  </span>
                </span>
                <span className="tag green">pinned</span>
                <I.IconChevronRight size={11} />
              </button>
            ))}
          </div>
        )}
      </section>


    </div>
  );
}
