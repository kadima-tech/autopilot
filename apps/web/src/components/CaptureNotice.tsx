import { useEffect } from "react";
import { captureNotice, unresolvedCaptures } from "../lib/noteCapture";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

/**
 * The transient success toast for a filed note.
 *
 * It names the destination and opens the note there in one action. Unresolved
 * routes never use this toast; they use the persistent prompt so a timeout can
 * not lose them.
 */
export function CaptureNotice({ state }: { state: UiState }) {
  const capture = state.captureNotice;
  const notice = capture ? captureNotice(capture) : null;
  const hasPrompt = unresolvedCaptures(state.noteCaptures).length > 0;

  useEffect(() => {
    if (!capture) return;
    const timer = setTimeout(() => {
      if (store.state.captureNotice?.id === capture.id) store.set({ captureNotice: null });
    }, 12_000);
    return () => clearTimeout(timer);
  }, [capture?.id, capture]);

  if (!capture || !notice) return null;

  const dismiss = () => {
    store.set({ captureNotice: null });
    void store.acknowledgeNoteCapture(capture.id);
  };

  const open = () => {
    if (capture.projectId && capture.projectNoteId) {
      store.closeCapture();
      store.openNote(capture.projectId, capture.projectNoteId);
    }
    dismiss();
  };

  return (
    <div
      className={`capture-notice${hasPrompt ? " with-prompt" : ""}`}
      role="status"
      aria-live="polite"
      data-status={capture.status}
    >
      <div className="capture-notice-icon" aria-hidden="true">
        <I.IconCheck size={14} />
      </div>
      <div className="capture-notice-body">
        <strong>{notice.title}</strong>
        <span>{notice.body}</span>
      </div>
      <button className="btn tiny primary" onClick={open}>
        {notice.actionLabel}
      </button>
      <button className="icon-btn" aria-label="Dismiss capture notification" onClick={dismiss}>
        <I.IconX size={12} />
      </button>
    </div>
  );
}
