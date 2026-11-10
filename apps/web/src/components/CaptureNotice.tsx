import { useEffect, useState } from "react";
import type { NoteCaptureView } from "@autopilot/contracts";
import { captureNotice } from "../lib/noteCapture";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

/**
 * The global route notification.
 *
 * Mounted in the shell so filing a note is announced on whatever screen the
 * user is on. The action is the correction/consumption path: open the note in
 * its destination, choose a project, or retry a failed route.
 */
export function CaptureNotice({ state }: { state: UiState }) {
  const capture = state.captureNotice;
  const notice = capture ? captureNotice(capture) : null;
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!capture) return;
    setBusy(false);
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

  const act = async () => {
    if (notice.action === "open") {
      if (capture.projectId && capture.projectNoteId) {
        store.closeCapture();
        store.openNote(capture.projectId, capture.projectNoteId);
      }
      dismiss();
      return;
    }
    if (notice.action === "choose") {
      store.openCapture();
      dismiss();
      return;
    }
    if (notice.action === "retry") {
      setBusy(true);
      const result = await store.retryNoteCapture(capture.id);
      setBusy(false);
      if (result.ok) {
        const next = result.result?.capture as NoteCaptureView | undefined;
        if (next) store.upsertNoteCapture(next);
        store.set({ captureNotice: null });
        void store.acknowledgeNoteCapture(capture.id);
      }
    }
  };

  return (
    <div className="capture-notice" role="status" aria-live="polite" data-status={capture.status}>
      <div className="capture-notice-icon" aria-hidden="true">
        {capture.status === "filed" ? (
          <I.IconCheck size={14} />
        ) : capture.status === "failed" ? (
          <I.IconAlert size={14} />
        ) : (
          <I.IconInbox size={14} />
        )}
      </div>
      <div className="capture-notice-body">
        <strong>{notice.title}</strong>
        <span>{notice.body}</span>
      </div>
      <button className="btn tiny primary" disabled={busy} onClick={() => void act()}>
        {busy ? "Retrying…" : notice.actionLabel}
      </button>
      <button className="icon-btn" aria-label="Dismiss capture notification" onClick={dismiss}>
        <I.IconX size={12} />
      </button>
    </div>
  );
}
