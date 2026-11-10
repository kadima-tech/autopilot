import { useState } from "react";
import { DESIGN_STAGE_LABELS, type ProjectTaskView } from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { store } from "../lib/store";
import { Markdown } from "./Markdown";
import * as I from "./icons";

function refreshTask(taskId: string) {
  store.invalidateProjectTask(taskId);
  void store.loadProjectTask(taskId);
  void store.refreshProjectTasks();
}

export function DesignTicketPanel({ task }: { task: ProjectTaskView }) {
  return <section className="task-page-panel design-ticket-panel">
    <div className="task-page-panel-head"><span>Design run</span><span className="tag board-kind design">Design ticket</span></div>
    <p>{task.design ? DESIGN_STAGE_LABELS[task.design.stage] : "Ready to design"}
      {task.design?.awaitingGate ? ` · ${task.design.awaitingGate.toUpperCase()} pending` : ""}</p>
    <p className="hint">Open Design to talk the brief through with the agent, review the four visual designs and pick one to hand off.</p>
    <button className="btn primary" onClick={() => store.openDesignTask(task.id)}>Open in Design <I.IconArrowRight size={12} /></button>
  </section>;
}

/**
 * The optional design link on a feature ticket.
 *
 * Default-off. Turning it on creates or links exactly one design ticket;
 * turning it off before work starts removes that ticket, so no orphan is left.
 * A feature without design simply goes to engineering.
 */
export function FeatureDesignPanel({ task }: { task: ProjectTaskView }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const linked = task.designTicket;
  const spec = task.designSpec;

  const setNeedsDesign = async (next: boolean) => {
    setBusy(true);
    setError(null);
    const result = await postCommand("projectTask.update", {
      taskId: task.id,
      needsDesign: next,

    });
    setBusy(false);
    if (!result.ok) {
      setError(result.error ?? "Could not change the design flag.");
      return;
    }
    refreshTask(task.id);
  };

  return (
    <section className="task-page-panel design-feature-panel">
      <div className="task-page-panel-head">
        <span>Design</span>
        {task.needsDesign ? <span className="tag board-kind design">Needs design</span> : null}
        <span className="grow" />
        <label className="design-needs-toggle">
          <input
            type="checkbox"
            checked={task.needsDesign}
            disabled={busy}
            onChange={(event) => void setNeedsDesign(event.target.checked)}
          />
          Needs design
        </label>
      </div>
      <p className="hint">
        Optional feature-scoped design. On creates one linked design ticket for this feature; off before
        any stage work removes it. A feature without design goes straight to engineering.
      </p>

      {!linked && !task.needsDesign ? (
        <div className="design-feature-setup">
          <button className="btn" disabled={busy} onClick={() => void setNeedsDesign(true)}>
            <I.IconPlus size={12} />
            Create design ticket
          </button>
        </div>
      ) : null}

      {linked ? (
        <button className="design-linked-ticket" onClick={() => store.openProjectTask(linked.id)}>
          <span className="status-dot amber" />
          <span className="design-linked-ticket-main">
            <span className="design-linked-ticket-title">{linked.title}</span>
            <span className="hint">
              {linked.status.replace(/_/g, " ")}
              {linked.stage ? ` · ${DESIGN_STAGE_LABELS[linked.stage]}` : ""}
              {linked.awaitingGate ? ` · ${linked.awaitingGate.toUpperCase()} pending` : ""}
            </span>
          </span>
          <I.IconChevronRight size={11} />
        </button>
      ) : task.needsDesign ? (
        <div className="task-page-empty">The design ticket is being created. Refresh the board.</div>
      ) : null}

      {spec ? (
        <div className="design-pinned-spec">
          <div className="task-page-panel-head">
            <span>Pinned design spec</span>
            <span className="tag green">
              v{spec.version} · {spec.mode}
            </span>
          </div>
          <div className="design-pinned-spec-body">
            <Markdown text={spec.body} />
          </div>
          <span className="hint">
            Attached to this implementation ticket when G3 approved and pinned it. A later spec draft
            cannot replace this version.
          </span>
        </div>
      ) : null}

      {error ? <div className="banner">{error}</div> : null}
    </section>
  );
}
