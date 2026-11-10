import type { NoteCaptureStatus, NoteCaptureView } from "@autopilot/contracts";

export type CaptureNoticeAction = "open";

export interface CaptureNotice {
  title: string;
  /** The destination the user needs, in one line. */
  body: string;
  action: CaptureNoticeAction;
  actionLabel: string;
}

export interface CapturePrompt {
  title: string;
  body: string;
  /** How many captures are waiting for a destination or a retry. */
  count: number;
}

export function captureStatusLabel(status: NoteCaptureStatus): string {
  switch (status) {
    case "filed":
      return "Filed";
    case "needs_project":
      return "Needs a project";
    case "failed":
      return "Failed";
    default:
      return "Routing…";
  }
}

/** The exact destination sentence; never invents a project when none is known. */
export function captureDestination(capture: NoteCaptureView): string {
  if (capture.status === "filed") {
    return capture.projectName ? `Filed to ${capture.projectName}` : "Filed";
  }
  if (capture.status === "needs_project") return "Needs a project";
  if (capture.status === "failed") return "Not filed";
  return "Routing…";
}

/**
 * Filing is the only transient toast. Unresolved/failed routes are represented
 * by a persistent prompt instead, so closing a toast can never lose the note.
 */
export function captureNotice(capture: NoteCaptureView): CaptureNotice | null {
  if (capture.status !== "filed") return null;
  return {
    title: captureDestination(capture),
    body: capture.title.trim() || capture.excerpt || "Your note was filed.",
    action: "open",
    actionLabel: "Open note",
  };
}

/** Notes Autopilot accepted but could not file on its own. */
export function unresolvedCaptures(captures: NoteCaptureView[]): NoteCaptureView[] {
  return captures.filter(
    (capture) => capture.status === "needs_project" || capture.status === "failed",
  );
}

/**
 * The persistent bottom-right prompt.
 *
 * It deliberately does not auto-dismiss: while a note has no destination, the
 * user needs a durable way back into the dedicated resolve modal.
 */
export function capturePrompt(captures: NoteCaptureView[]): CapturePrompt | null {
  const waiting = unresolvedCaptures(captures);
  if (waiting.length === 0) return null;
  const first = waiting[0]!;
  const count = waiting.length;
  return {
    title:
      count === 1
        ? "Autopilot couldn't place a note"
        : `Autopilot couldn't place ${count} notes`,
    body:
      first.error ||
      first.reason ||
      first.excerpt ||
      "Choose where this note should go and it will be filed without being lost.",
    count,
  };
}

/** One-line routing provenance for the resolve modal. */
export function captureRoutingLabel(capture: NoteCaptureView): string | null {
  const routing = capture.routing;
  if (!routing) return null;
  if (routing.basis === "shorthand" && routing.shorthand) {
    // An unresolved shorthand is not a successful route; do not describe it as
    // one while the user is choosing the destination.
    if (capture.status === "needs_project" || capture.status === "failed") {
      return `#${routing.shorthand} did not resolve to one project`;
    }
    return `Routed by #${routing.shorthand}`;
  }
  if (routing.basis === "manual") return "Filed by you";
  const percent = Math.round(routing.confidence * 100);
  return routing.confidence > 0
    ? `Inferred from note content · ${percent}% confidence`
    : "Inferred from note content";
}
