import { MAX_CAPTURE_NOTE, screenshotCaption } from "@autopilot/contracts";
import type { ProjectPlaybook } from "./project-playbook";

/**
 * The end-of-run screenshot plan: whether a run owes one and which capture
 * commands to try. The API decides from the run's changed paths, never from
 * the prompt, so a visual change cannot finish with no attempt recorded.
 */
/** A run must finish; a capture that hangs is a failed attempt, not a stuck run. */
export const AUTO_CAPTURE_TIMEOUT_MS = 3 * 60 * 1000;

export interface CaptureAttempt {
  /** How the screenshot would be produced, stated on the image or the failure. */
  label: string;
  command: string;
}

export interface CapturePlan {
  surface: string;
  route: string;
  attempts: CaptureAttempt[];
}

/** The directory that best names the changed surface, for a caption. */
function surfaceFromPaths(paths: readonly string[]): string {
  const first = paths.map((path) => path.trim()).find(Boolean);
  if (!first) return "the changed surface";
  const parts = first.replace(/\\/g, "/").split("/").filter(Boolean);
  const directory = parts.slice(0, -1).join("/");
  return directory ? `the surface changed in ${directory}` : "the changed surface";
}

/**
 * The capture commands for a visual run.
 *
 * `capture` is the project's documented screenshot command; `captureFallback`
 * is the fixture/component render the project names for a window that cannot
 * repaint (headless, locked or asleep). A project without either still gets a
 * plan with no attempts, so the completion records why rather than silently
 * claiming the change was not visual.
 */
export function capturePlan(playbook: ProjectPlaybook, visualPaths: readonly string[]): CapturePlan {
  const attempts: CaptureAttempt[] = [];
  if (playbook.capture) attempts.push({ label: "project capture command", command: playbook.capture });
  if (playbook.captureFallback) {
    attempts.push({ label: "fixture/render fallback", command: playbook.captureFallback });
  }
  return {
    surface: playbook.captureSurface ?? surfaceFromPaths(visualPaths),
    route: playbook.captureRoute ?? "",
    attempts,
  };
}

/**
 * Why a visual run has no screenshot, in the run's own record. Every attempt
 * is named with the real failure, and a missing fallback is said out loud
 * rather than left for the reader to assume.
 */
export function captureFailureNote(attempts: readonly string[], hasFallback: boolean): string {
  const tried = attempts.length
    ? attempts.join("; ")
    : hasFallback
      ? "no capture command ran"
      : "the project playbook has no capture command";
  const fallback = hasFallback ? "" : " No fixture/render fallback is configured.";
  return `${tried}.${fallback}`.trim().slice(0, MAX_CAPTURE_NOTE);
}

/** The caption an automatically captured run screenshot carries. */
export function automaticCaption(input: {
  surface: string;
  width: number;
  height: number;
  path: string;
}): string {
  return screenshotCaption({
    surface: input.surface,
    viewport: `${input.width}×${input.height}`,
    path: input.path,
  });
}
