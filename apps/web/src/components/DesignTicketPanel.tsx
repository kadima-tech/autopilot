import { useState } from "react";
import {
  DESIGN_INTENTS,
  DESIGN_INTENT_LABELS,
  DESIGN_MODE_DEFINITIONS,
  DESIGN_STAGE_LABELS,
  type DesignIntent,
  type DesignOutputMode,
  type ProjectTaskView,
} from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { store } from "../lib/store";
import { DesignReview } from "./DesignReview";
import { Markdown } from "./Markdown";
import * as I from "./icons";

function refreshTask(taskId: string) {
  store.invalidateProjectTask(taskId);
  void store.loadProjectTask(taskId);
  void store.refreshProjectTasks();
}

/**
 * The design loop shown on a design ticket.
 *
 * The ticket uses the same board statuses as any other card. This panel is the
 * explicit start control: it runs one stage, shows the pending human gate, and
 * never offers a worker spawn.
 */
export function DesignTicketPanel({ task }: { task: ProjectTaskView }) {
  const [reviewOpen, setReviewOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const design = task.design;

  const start = async () => {
    setBusy(true);
    setError(null);
    const result = await store.startDesignTicket(task.id);
    setBusy(false);
    if (!result.ok) setError(result.error ?? "The design stage could not be started.");
    else refreshTask(task.id);
  };

  const waiting = Boolean(design?.awaitingGate);
  const finished = task.status === "done" || task.status === "cancelled";

  return (
    <section className="task-page-panel design-ticket-panel">
      <div className="task-page-panel-head">
        <span>Design run</span>
        <span className="tag board-kind design">Design ticket</span>
        <span className="grow" />
        {design ? <span className={`pill ${task.status}`}>{design.status.replace(/_/g, " ")}</span> : null}
      </div>
      <p className="hint">
        This ticket runs the fixed five-stage loop on the same board. Each status move is a normal
        board move; G1, G2 and G3 pause for a human decision, and no stage starts a worker.
      </p>

      {!design ? (
        <div className="task-page-empty">
          No design review is attached yet. Start the design ticket to create the review record.
          <div className="design-ticket-actions">
            <button className="btn primary" disabled={busy || finished} onClick={() => void start()}>
              <I.IconPlay size={12} />
              {busy ? "Starting…" : "Start design"}
            </button>
          </div>
        </div>
      ) : (
        <>
          <dl className="task-page-meta design-ticket-meta">
            <div>
              <dt>Stage</dt>
              <dd>{DESIGN_STAGE_LABELS[design.stage]}</dd>
            </div>
            <div>
              <dt>Pending gate</dt>
              <dd>
                {design.awaitingGate ? (
                  <span className="tag amber">{design.awaitingGate.toUpperCase()} pending</span>
                ) : (
                  <span className="faint">none</span>
                )}
              </dd>
            </div>
            <div>
              <dt>Intent</dt>
              <dd>{DESIGN_INTENT_LABELS[design.intent]}</dd>
            </div>
            <div>
              <dt>Output mode</dt>
              <dd>{design.mode}</dd>
            </div>
            <div>
              <dt>Feature</dt>
              <dd>
                {design.featureTaskId ? (
                  <button
                    className="btn tiny"
                    onClick={() => store.openProjectTask(design.featureTaskId!)}
                  >
                    <I.IconLayers size={11} />
                    {design.featureTaskTitle ?? "Feature ticket"}
                  </button>
                ) : (
                  <span className="faint">Not linked</span>
                )}
              </dd>
            </div>
          </dl>

          {waiting ? (
            <div className="banner design-gate-banner">
              Paused at {design.awaitingGate?.toUpperCase()}. Approve or reject it in the design review
              before the next stage can run.
            </div>
          ) : null}
          {error ? <div className="banner">{error}</div> : null}

          <div className="design-ticket-actions">
            <button
              className="btn primary"
              disabled={busy || finished || waiting}
              title={waiting ? "Decide the pending gate first" : "Run the next design stage"}
              onClick={() => void start()}
            >
              <I.IconPlay size={12} />
              {busy
                ? "Working…"
                : task.status === "done"
                  ? "Design done"
                  : waiting
                    ? `${design.awaitingGate?.toUpperCase()} pending`
                    : `Start ${DESIGN_STAGE_LABELS[design.stage]}`}
            </button>
            <button className="btn" onClick={() => setReviewOpen(true)}>
              <I.IconSparkles size={12} />
              Open design review
            </button>
            <span className="hint">No worker is started by this ticket.</span>
          </div>
        </>
      )}

      {error ? <div className="banner">{error}</div> : null}

      {reviewOpen && design ? (
        <div
          className="overlay design-review-overlay"
          onMouseDown={(event) => event.target === event.currentTarget && setReviewOpen(false)}
        >
          <div
            className="design-review-overlay-body"
            role="dialog"
            aria-modal="true"
            aria-label="Design review"
          >
            <DesignReview
              reviewId={design.reviewId}
              onClose={() => setReviewOpen(false)}
              onChanged={() => refreshTask(task.id)}
            />
          </div>
        </div>
      ) : null}
    </section>
  );
}

/**
 * The optional design link on a feature ticket.
 *
 * Default-off. Turning it on creates or links exactly one design ticket;
 * turning it off before work starts removes that ticket, so no orphan is left.
 * A feature without design simply goes to engineering.
 */
export function FeatureDesignPanel({ task }: { task: ProjectTaskView }) {
  const [intent, setIntent] = useState<DesignIntent>("new_feature");
  const [mode, setMode] = useState<DesignOutputMode>("annotated-spec");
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
      ...(next ? { designIntent: intent, designMode: mode } : {}),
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
          <label className="field">
            <span>Intent</span>
            <select
              value={intent}
              onChange={(event) => setIntent(event.target.value as DesignIntent)}
            >
              {DESIGN_INTENTS.map((value) => (
                <option key={value} value={value}>
                  {DESIGN_INTENT_LABELS[value]}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>Output mode</span>
            <select value={mode} onChange={(event) => setMode(event.target.value as DesignOutputMode)}>
              {DESIGN_MODE_DEFINITIONS.map((value) => (
                <option key={value.id} value={value.id}>
                  {value.label}
                </option>
              ))}
            </select>
          </label>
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
