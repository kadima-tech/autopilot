import type { NoteCaptureStatus, NoteCaptureView } from "@autopilot/contracts";

export type CaptureNoticeAction = "open" | "choose" | "retry" | "review";

export interface CaptureNotice {
  /** Short heading shown in the toast and the tray row. */
  title: string;
  /** The destination/reason the user needs, in one line. */
  body: string;
  action: CaptureNoticeAction;
  actionLabel: string;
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
 * The user-facing notification for a route outcome.
 *
 * Filing names the destination and offers the one action that opens the note
 * there. Failure states the reason and leaves the note recoverable (retry or
 * choose a project). `pending` deliberately has no notification.
 */
export function captureNotice(capture: NoteCaptureView): CaptureNotice | null {
  if (capture.status === "filed") {
    return {
      title: captureDestination(capture),
      body: capture.title.trim() || capture.excerpt || "Your note was filed.",
      action: "open",
      actionLabel: "Open note",
    };
  }
  if (capture.status === "failed") {
    return {
      title: "Note could not be filed",
      body: capture.error || capture.reason || "Choose a project and try again.",
      action: "retry",
      actionLabel: "Retry",
    };
  }
  if (capture.status === "needs_project") {
    return {
      title: "Which project should this note go to?",
      body: capture.reason || "The router could not confidently choose a project.",
      action: "choose",
      actionLabel: "Choose project",
    };
  }
  return null;
}

/** One-line routing provenance for the tray row. */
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
