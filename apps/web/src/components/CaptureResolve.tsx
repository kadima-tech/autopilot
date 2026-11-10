import { useEffect, useState } from "react";
import type { NoteCaptureView } from "@autopilot/contracts";
import { captureRoutingLabel, unresolvedCaptures } from "../lib/noteCapture";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

/**
 * The dedicated correction modal.
 *
 * This is the only place the unresolved captures are listed. It exists to
 * answer one question — where should this note go? — and nothing else. The
 * persistent prompt opens it; filing or retrying removes the row.
 */
export function CaptureResolve({ state }: { state: UiState }) {
  const [choices, setChoices] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!state.captureResolveOpen) return;
    setError(null);
    void store.refreshNoteCaptures();
  }, [state.captureResolveOpen]);

  if (!state.captureResolveOpen) return null;

  const waiting = unresolvedCaptures(state.noteCaptures);
  const projects = state.projects;
  // No implicit default: resolving an ambiguous route must be an explicit
  // choice, even though the candidate buttons are one-click.
  const choiceFor = (capture: NoteCaptureView) => choices[capture.id] ?? "";

  const finishIfResolved = () => {
    if (unresolvedCaptures(store.state.noteCaptures).length === 0) {
      store.closeCaptureResolve();
    }
  };

  const resolve = async (capture: NoteCaptureView, projectId: string) => {
    if (!projectId) {
      setError("Choose a project first.");
      return;
    }
    setBusy(capture.id);
    setError(null);
    try {
      const result = await store.resolveNoteCapture(capture.id, projectId);
      if (!result.ok) {
        setError(result.error ?? "The note could not be filed.");
        return;
      }
      const filed = result.result?.capture as NoteCaptureView | undefined;
      if (filed) store.upsertNoteCapture(filed);
      finishIfResolved();
    } finally {
      setBusy(null);
    }
  };

  const retry = async (capture: NoteCaptureView) => {
    setBusy(capture.id);
    setError(null);
    try {
      const result = await store.retryNoteCapture(capture.id);
      if (!result.ok) {
        setError(result.error ?? "The note could not be retried.");
        return;
      }
      const next = result.result?.capture as NoteCaptureView | undefined;
      if (next) store.upsertNoteCapture(next);
      finishIfResolved();
    } finally {
      setBusy(null);
    }
  };

  return (
    <div
      className="overlay capture-overlay"
      onMouseDown={(event) => event.target === event.currentTarget && store.closeCaptureResolve()}
    >
      <div
        className="modal capture-resolve"
        role="dialog"
        aria-modal="true"
        aria-label="Choose where a note should go"
      >
        <header className="modal-head capture-resolve-head">
          <div>
            <strong>
              <I.IconInbox size={14} /> Where should this note go?
            </strong>
            <span className="hint">
              Autopilot saved the note but couldn't choose a project. Picking one files it.
            </span>
          </div>
          <button
            className="icon-btn"
            aria-label="Close project chooser"
            onClick={() => store.closeCaptureResolve()}
          >
            <I.IconX size={13} />
          </button>
        </header>

        {error ? (
          <div className="capture-resolve-error" role="alert">
            <span>{error}</span>
            <button className="icon-btn" aria-label="Dismiss" onClick={() => setError(null)}>
              ×
            </button>
          </div>
        ) : null}

        {waiting.length === 0 ? (
          <div className="capture-resolve-empty">
            <p>Every captured note now has a destination.</p>
            <button className="btn" onClick={() => store.closeCaptureResolve()}>
              Close
            </button>
          </div>
        ) : (
          <div className="capture-resolve-list">
            {waiting.map((capture) => {
              const routing = captureRoutingLabel(capture);
              return (
                <article key={capture.id} className="capture-resolve-card" data-status={capture.status}>
                  <p className="capture-resolve-excerpt">
                    {capture.title.trim() || capture.excerpt || "Rough note"}
                  </p>
                  {capture.reason || capture.error ? (
                    <p className="capture-resolve-reason">{capture.error ?? capture.reason}</p>
                  ) : null}
                  {routing ? <p className="capture-resolve-routing">{routing}</p> : null}
                  {capture.candidates.length > 0 ? (
                    <div className="capture-resolve-suggestions">
                      {capture.candidates.map((candidate) => (
                        <button
                          key={candidate.projectId}
                          className="btn tiny"
                          title={candidate.reason}
                          disabled={busy === capture.id}
                          onClick={() => void resolve(capture, candidate.projectId)}
                        >
                          {candidate.projectName}
                        </button>
                      ))}
                    </div>
                  ) : null}
                  <div className="capture-resolve-actions">
                    <select
                      aria-label={`Destination project for ${capture.title || capture.excerpt}`}
                      value={choiceFor(capture)}
                      onChange={(event) =>
                        setChoices((current) => ({ ...current, [capture.id]: event.target.value }))
                      }
                    >
                      <option value="">Choose a project…</option>
                      {projects.map((project) => (
                        <option key={project.id} value={project.id}>
                          {project.name}
                        </option>
                      ))}
                    </select>
                    <button
                      className="btn primary"
                      disabled={busy === capture.id || !choiceFor(capture)}
                      onClick={() => void resolve(capture, choiceFor(capture))}
                    >
                      {busy === capture.id ? "Filing…" : "File note"}
                    </button>
                    {capture.status === "failed" ? (
                      <button
                        className="btn"
                        disabled={busy === capture.id}
                        onClick={() => void retry(capture)}
                      >
                        <I.IconRefresh size={11} /> Retry
                      </button>
                    ) : null}
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
