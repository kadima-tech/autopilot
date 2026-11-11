import { parseImageOutputs } from "@autopilot/contracts";
import { Markdown } from "../../components/Markdown";
import { ImageGallery } from "./ImageGallery";

/**
 * The diffstat attached to `run.completed`, formatted for one status line.
 * Anything malformed is simply omitted: it is decoration, not run state.
 */
export function runDiffstatLabel(value: unknown): string | null {
  if (!value || typeof value !== "object") return null;
  const stats = value as Record<string, unknown>;
  const { files, additions, deletions } = stats;
  if (!isFiniteNumber(files) || !isFiniteNumber(additions) || !isFiniteNumber(deletions)) {
    return null;
  }
  return `${String(files)} file${files === 1 ? "" : "s"}, +${String(additions)} −${String(deletions)}`;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/**
 * The end of a run is lifecycle state, not another chat turn.
 *
 * When the harness already streamed its answer, show only the completion
 * marker (plus the diffstat) so the answer is not repeated. A harness that never
 * emitted a message still gets its summary, because that is the only answer it
 * produced.
 *
 * In both cases the screenshots the run published are rendered here as the
 * task's visual output, so a user can see what changed without opening the app
 * the run was working on.
 */
export function RunCompleted({ data }: { data: { payload: Record<string, unknown>; hasAnswer: boolean } }) {
  const { payload, hasAnswer } = data;
  const detail = runDiffstatLabel(payload.diffstat);
  const images = parseImageOutputs(payload.images);
  const screenshotLabel = images.length
    ? `${images.length} screenshot${images.length === 1 ? "" : "s"}`
    : null;

  if (hasAnswer) {
    return (
      <div className="run-completed">
        <div className="event-line">
          <span style={{ color: "var(--green)" }}>Run completed</span>
          {detail && <span className="hint">{detail}</span>}
          {screenshotLabel && <span className="hint">{screenshotLabel}</span>}
        </div>
        <ImageGallery images={images} className="run-completed-images" />
      </div>
    );
  }

  const summary = typeof payload.summary === "string" ? payload.summary.trim() : "";
  return (
    <div className="msg agent-answer">
      <Markdown text={summary || "Run completed."} />
      {detail && <div className="hint">{detail}</div>}
      {screenshotLabel && <div className="hint">{screenshotLabel}</div>}
      <ImageGallery images={images} className="run-completed-images" />
    </div>
  );
}
