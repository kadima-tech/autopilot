import { capturePrompt } from "../lib/noteCapture";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

/**
 * Persistent unresolved-route prompt.
 *
 * It does not auto-dismiss and has no close action: while a note has no
 * destination, this is the durable way back into the resolve modal. Once the
 * note is filed or retried successfully, the prompt disappears on its own.
 */
export function CapturePrompt({ state }: { state: UiState }) {
  // The prompt is the durable entry point, not another layer over the modal it
  // opens (or over quick capture).
  if (state.captureOpen || state.captureResolveOpen) return null;
  const prompt = capturePrompt(state.noteCaptures);
  if (!prompt) return null;

  return (
    <div className="capture-prompt" role="status" aria-live="polite">
      <div className="capture-prompt-icon" aria-hidden="true">
        <I.IconAlert size={14} />
      </div>
      <div className="capture-prompt-body">
        <strong>{prompt.title}</strong>
        <span>{prompt.body}</span>
      </div>
      <button className="btn primary" onClick={() => store.openCaptureResolve()}>
        Choose project
      </button>
    </div>
  );
}
