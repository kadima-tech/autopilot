import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  MAX_PROJECT_NOTE_BODY,
  MAX_PROJECT_NOTE_TITLE,
  type NoteCaptureView,
} from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import {
  captureDestination,
  captureRoutingLabel,
  captureStatusLabel,
} from "../lib/noteCapture";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

function canResolve(capture: NoteCaptureView): boolean {
  return (
    (capture.status === "needs_project" || capture.status === "failed") &&
    !capture.projectNoteId
  );
}

/**
 * The one global capture surface.
 *
 * It is mounted at the app shell, not inside a project, so capture never
 * depends on the current screen or a destination choice. Submitting accepts the
 * note (`pending`) and closes nothing: the same panel shows the persisted
 * routing state and every correction path (ask, retry, open, move).
 */
export function CaptureWorkspace({ state }: { state: UiState }) {
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [banner, setBanner] = useState<string | null>(null);
  const [choices, setChoices] = useState<Record<string, string>>({});
  const [moving, setMoving] = useState<string | null>(null);
  const [transferring, setTransferring] = useState<string | null>(null);
  const [moveTargets, setMoveTargets] = useState<Record<string, string>>({});
  const textRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    if (!state.captureOpen) return;
    void store.refreshNoteCaptures();
    const timer = setTimeout(() => textRef.current?.focus(), 0);
    return () => clearTimeout(timer);
  }, [state.captureOpen]);

  if (!state.captureOpen) return null;

  const projects = state.projects;
  const unresolved = state.noteCaptures.filter((capture) => capture.status !== "filed").length;
  const choiceFor = (capture: NoteCaptureView) =>
    choices[capture.id] ??
    capture.candidates[0]?.projectId ??
    projects[0]?.id ??
    "";

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    if (!body.trim()) {
      setError("Write a note first.");
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const result = await postCommand("note.capture", { title, body });
      if (!result.ok) {
        setError(result.error ?? "The note could not be captured.");
        return;
      }
      const capture = result.result?.capture as NoteCaptureView | undefined;
      if (capture) store.upsertNoteCapture(capture);
      setTitle("");
      setBody("");
      setBanner("Captured. Routing in the background…");
      textRef.current?.focus();
    } finally {
      setSaving(false);
    }
  };

  const resolve = async (capture: NoteCaptureView, projectId: string) => {
    if (!projectId) {
      setError("Choose a project first.");
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const result = await store.resolveNoteCapture(capture.id, projectId);
      if (!result.ok) {
        setError(result.error ?? "The note could not be filed.");
        return;
      }
      const filed = result.result?.capture as NoteCaptureView | undefined;
      if (filed) store.upsertNoteCapture(filed);
      setBanner(`${captureDestination(filed ?? capture)}.`);
    } finally {
      setSaving(false);
    }
  };

  const retry = async (capture: NoteCaptureView) => {
    setSaving(true);
    setError(null);
    try {
      const result = await store.retryNoteCapture(capture.id);
      if (!result.ok) {
        setError(result.error ?? "The note could not be retried.");
        return;
      }
      const next = result.result?.capture as NoteCaptureView | undefined;
      if (next) store.upsertNoteCapture(next);
      setBanner("Retrying the route…");
    } finally {
      setSaving(false);
    }
  };

  const move = async (capture: NoteCaptureView) => {
    const target = moveTargets[capture.id];
    if (!target) {
      setError("Choose a destination project first.");
      return;
    }
    setTransferring(capture.id);
    setError(null);
    try {
      const result = await store.transferNote(capture, target);
      if (!result.ok) {
        setError(result.error ?? "The note could not be moved.");
        return;
      }
      const destination = projects.find((project) => project.id === target)?.name ?? "the new project";
      setBanner(`Note moved to ${destination}.`);
      setMoveTargets((current) => ({ ...current, [capture.id]: "" }));
      void store.refreshNoteCaptures();
    } finally {
      setTransferring(null);
    }
  };

  const open = (capture: NoteCaptureView) => {
    if (!capture.projectId || !capture.projectNoteId) return;
    store.openNote(capture.projectId, capture.projectNoteId);
    store.closeCapture();
    void store.acknowledgeNoteCapture(capture.id);
  };

  return (
    <div
      className="overlay capture-overlay"
      onMouseDown={(event) => event.target === event.currentTarget && store.closeCapture()}
    >
      <div className="modal capture-workspace" role="dialog" aria-label="Capture a note">
        <header className="modal-head capture-head">
          <div>
            <strong>
              <I.IconInbox size={14} /> Capture a note
            </strong>
            <span className="hint">Available from any screen. No project needed.</span>
          </div>
          <button className="icon-btn" aria-label="Close capture" onClick={() => store.closeCapture()}>
            <I.IconX size={13} />
          </button>
        </header>

        <form className="capture-form" onSubmit={(event) => void submit(event)}>
          <input
            className="capture-title"
            aria-label="Note title"
            placeholder="Title (optional)"
            value={title}
            maxLength={MAX_PROJECT_NOTE_TITLE}
            onChange={(event) => setTitle(event.target.value)}
          />
          <textarea
            ref={textRef}
            className="capture-body"
            aria-label="Rough note"
            placeholder="Write the rough note. Add #project to route it, or leave the router to infer it."
            value={body}
            maxLength={MAX_PROJECT_NOTE_BODY}
            onChange={(event) => setBody(event.target.value)}
            onKeyDown={(event) => {
              if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
                event.preventDefault();
                void submit();
              }
            }}
          />
          <div className="capture-form-foot">
            <span className="hint">⌘↵ to capture · #shorthand routes explicitly</span>
            <span className="grow" />
            <button className="btn primary" type="submit" disabled={saving || !body.trim()}>
              <I.IconPlus size={12} /> {saving ? "Capturing…" : "Capture note"}
            </button>
          </div>
        </form>

        {banner ? (
          <div className="notes-banner capture-banner" role="status">
            <span>{banner}</span>
            <button className="icon-btn" aria-label="Dismiss capture message" onClick={() => setBanner(null)}>
              ×
            </button>
          </div>
        ) : null}
        {error ? (
          <div className="planning-error capture-error" role="alert">
            <span>{error}</span>
            <button className="icon-btn" aria-label="Dismiss capture error" onClick={() => setError(null)}>
              ×
            </button>
          </div>
        ) : null}

        <section className="capture-list" aria-label="Recent captures">
          <header className="capture-list-head">
            <strong>Recent captures</strong>
            <span className="hint">
              {unresolved > 0
                ? `${unresolved} awaiting a destination`
                : "Filed notes open in one action"}
            </span>
            <span className="grow" />
            <button
              className="btn tiny"
              onClick={() => void store.refreshNoteCaptures()}
              title="Refresh captures"
            >
              <I.IconRefresh size={11} /> Refresh
            </button>
          </header>

          {!state.noteCapturesLoaded ? (
            <p className="hint capture-empty">Reading captures…</p>
          ) : state.noteCaptures.length === 0 ? (
            <p className="hint capture-empty">
              Nothing captured yet. The note is accepted immediately; routing happens
              in the background.
            </p>
          ) : (
            <ul className="capture-rows">
              {state.noteCaptures.map((capture) => {
                const routing = captureRoutingLabel(capture);
                const others = projects.filter((project) => project.id !== capture.projectId);
                return (
                  <li
                    key={capture.id}
                    className="capture-row"
                    data-status={capture.status}
                  >
                    <div className="capture-row-head">
                      <span className={`pill capture-${capture.status}`}>
                        {capture.status === "pending" ? (
                          <>
                            <span className="capture-spinner" aria-hidden="true" /> {captureStatusLabel(capture.status)}
                          </>
                        ) : (
                          captureStatusLabel(capture.status)
                        )}
                      </span>
                      <strong>{capture.title.trim() || capture.excerpt || "Rough note"}</strong>
                    </div>
                    <p className="capture-excerpt">{capture.excerpt || "No text yet."}</p>
                    <div className="capture-row-meta">
                      <span>{captureDestination(capture)}</span>
                      {routing ? <span>{routing}</span> : null}
                      <span className="grow" />
                      {capture.status === "filed" ? (
                        <>
                          <button className="btn tiny primary" onClick={() => open(capture)}>
                            Open note <I.IconArrowRight size={11} />
                          </button>
                          {others.length > 0 ? (
                            <button
                              className="btn tiny"
                              aria-expanded={moving === capture.id}
                              onClick={() =>
                                setMoving((current) => (current === capture.id ? null : capture.id))
                              }
                            >
                              Move
                            </button>
                          ) : null}
                        </>
                      ) : capture.status === "pending" ? (
                        <span className="hint">The note is not lost.</span>
                      ) : (
                        <>
                          {capture.status === "failed" ? (
                            <button className="btn tiny" disabled={saving} onClick={() => void retry(capture)}>
                              <I.IconRefresh size={11} /> Retry
                            </button>
                          ) : null}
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
                            className="btn tiny primary"
                            disabled={saving || !choiceFor(capture)}
                            onClick={() => void resolve(capture, choiceFor(capture))}
                          >
                            File note
                          </button>
                        </>
                      )}
                    </div>
                    {capture.status === "needs_project" && capture.candidates.length > 0 ? (
                      <div className="capture-suggestions">
                        {capture.candidates.map((candidate) => (
                          <button
                            key={candidate.projectId}
                            className="btn tiny"
                            title={candidate.reason}
                            onClick={() => void resolve(capture, candidate.projectId)}
                          >
                            {candidate.projectName}
                          </button>
                        ))}
                      </div>
                    ) : null}
                    {capture.status === "failed" && (capture.error || capture.reason) ? (
                      <p className="capture-reason">{capture.error ?? capture.reason}</p>
                    ) : null}
                    {capture.status === "needs_project" && capture.reason ? (
                      <p className="capture-reason">{capture.reason}</p>
                    ) : null}
                    {moving === capture.id && others.length > 0 ? (
                      <div className="capture-move">
                        <select
                          aria-label={`Move note to another project`}
                          value={moveTargets[capture.id] ?? ""}
                          onChange={(event) =>
                            setMoveTargets((current) => ({ ...current, [capture.id]: event.target.value }))
                          }
                        >
                          <option value="">Move to…</option>
                          {others.map((project) => (
                            <option key={project.id} value={project.id}>
                              {project.name}
                            </option>
                          ))}
                        </select>
                        <button
                          className="btn tiny"
                          disabled={transferring === capture.id || !moveTargets[capture.id]}
                          onClick={() => void move(capture)}
                        >
                          {transferring === capture.id ? "Moving…" : "Move note"}
                        </button>
                        <button className="btn tiny" disabled={transferring === capture.id} onClick={() => setMoving(null)}>
                          Cancel
                        </button>
                      </div>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      </div>
    </div>
  );
}
