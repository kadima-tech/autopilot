import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import { MAX_PROJECT_NOTE_BODY, type NoteCaptureView } from "@autopilot/contracts";
import { postCommand } from "../lib/api";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

/**
 * Quick capture.
 *
 * This is intentionally one field and one button: the note is accepted before
 * any routing decision, so there is nothing else to decide. Return submits;
 * Shift+Return keeps a newline. Anything the router cannot place is handled
 * later by the persistent prompt and the dedicated resolve modal.
 */
export function CaptureWorkspace({ state }: { state: UiState }) {
  const [body, setBody] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const textRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    if (!state.captureOpen) return;
    setBody("");
    setError(null);
    const timer = setTimeout(() => textRef.current?.focus(), 0);
    return () => clearTimeout(timer);
  }, [state.captureOpen]);

  if (!state.captureOpen) return null;

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    if (saving || !body.trim()) return;
    setSaving(true);
    setError(null);
    try {
      const result = await postCommand("note.capture", { body });
      if (!result.ok) {
        setError(result.error ?? "The note could not be captured.");
        return;
      }
      const capture = result.result?.capture as NoteCaptureView | undefined;
      if (capture) store.upsertNoteCapture(capture);
      setBody("");
      store.closeCapture();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key !== "Enter" || event.shiftKey) return;
    // Never submit while an IME composition is still being committed.
    if (event.nativeEvent.isComposing) return;
    event.preventDefault();
    void submit();
  };

  return (
    <div
      className="overlay capture-overlay"
      onMouseDown={(event) => event.target === event.currentTarget && store.closeCapture()}
    >
      <form
        className="modal capture-quick"
        role="dialog"
        aria-modal="true"
        aria-label="Capture a note"
        onSubmit={(event) => void submit(event)}
      >
        <div className="capture-quick-head">
          <strong>Capture a note</strong>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close capture"
            onClick={() => store.closeCapture()}
          >
            <I.IconX size={13} />
          </button>
        </div>
        <textarea
          ref={textRef}
          className="capture-quick-body"
          aria-label="Rough note"
          placeholder="What's on your mind?"
          value={body}
          maxLength={MAX_PROJECT_NOTE_BODY}
          onChange={(event) => setBody(event.target.value)}
          onKeyDown={onKeyDown}
        />
        {error ? (
          <p className="capture-quick-error" role="alert">
            {error}
          </p>
        ) : null}
        <div className="capture-quick-foot">
          <span className="hint">Return captures · Shift+Return adds a line · #project routes explicitly</span>
          <button className="btn primary" type="submit" disabled={saving || !body.trim()}>
            {saving ? "Capturing…" : "Capture"}
          </button>
        </div>
      </form>
    </div>
  );
}
