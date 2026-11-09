import { useEffect, useState } from "react";
import type { DesignReviewSummary } from "@autopilot/contracts";
import { fetchDesignReviews, relativeTime } from "../lib/api";
import { DesignReview } from "./DesignReview";
import { DesignReviewDialog } from "./DesignReviewDialog";
import * as I from "./icons";

const STATUS_LABEL: Record<DesignReviewSummary["status"], string> = {
  in_progress: "In progress",
  approved: "Spec approved",
  handed_off: "Handed off",
  blocked: "Blocked",
};

/**
 * The ticket entry into the same project Design record.
 *
 * It is deliberately a section, not a second workspace: selecting a review
 * opens the same DesignReview component the project Design surface uses.
 */
export function TicketDesignReviews({
  projectId,
  taskId,
  taskTitle,
  objective,
}: {
  projectId: string;
  taskId: string;
  taskTitle: string;
  objective: string;
}) {
  const [reviews, setReviews] = useState<DesignReviewSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [selectedReviewId, setSelectedReviewId] = useState<string | null>(null);

  const refresh = async () => {
    const result = await fetchDesignReviews({ projectTaskId: taskId });
    if (!result.ok || !result.reviews) {
      setError(result.error ?? "Could not read design reviews for this ticket.");
    } else {
      setError(null);
      setReviews(result.reviews);
    }
    setLoading(false);
  };

  useEffect(() => {
    void refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [taskId]);

  return (
    <section className="task-page-panel design-ticket-section">
      <div className="task-page-panel-head">
        <span>Design reviews</span>
        <span className="count">{reviews.length}</span>
        <span className="grow" />
        <button className="btn tiny" onClick={() => setDialogOpen(true)}>
          <I.IconSparkles size={11} />
          Start design review
        </button>
      </div>
      <p className="hint design-ticket-hint">
        A review is attached to this ticket and its project. It runs fixed artifacts with three human
        gates and never starts a worker; handoff creates one implementation ticket.
      </p>
      {error ? <div className="banner">{error}</div> : null}
      {loading ? (
        <div className="empty-note">Loading design reviews…</div>
      ) : reviews.length === 0 ? (
        <div className="task-page-empty">No design review is attached to this ticket yet.</div>
      ) : (
        <div className="design-review-list">
          {reviews.map((review) => (
            <button className="design-review-row" key={review.id} onClick={() => setSelectedReviewId(review.id)}>
              <span className={`status-dot ${review.status === "handed_off" || review.status === "approved" ? "green" : review.status === "blocked" ? "red" : "amber"}`} />
              <span className="design-review-row-main">
                <span className="design-review-row-title">{review.title}</span>
                <span className="design-review-row-meta">
                  {STATUS_LABEL[review.status]} · {review.modeLabel}
                  {review.awaitingGate ? ` · ${review.awaitingGate.toUpperCase()} pending` : ""}
                </span>
              </span>
              <span className="faint">{relativeTime(review.updatedAt)}</span>
              <I.IconChevronRight size={11} />
            </button>
          ))}
        </div>
      )}

      {dialogOpen ? (
        <DesignReviewDialog
          projectId={projectId}
          projectTaskId={taskId}
          defaultTitle={taskTitle}
          defaultBrief={objective}
          onClose={() => setDialogOpen(false)}
          onStarted={(review) => {
            setDialogOpen(false);
            setSelectedReviewId(review.id);
            void refresh();
          }}
        />
      ) : null}

      {selectedReviewId ? (
        <div
          className="overlay design-review-overlay"
          onMouseDown={(event) => event.target === event.currentTarget && setSelectedReviewId(null)}
        >
          <div className="design-review-overlay-body" role="dialog" aria-modal="true" aria-label="Design review">
            <DesignReview reviewId={selectedReviewId} onClose={() => setSelectedReviewId(null)} />
          </div>
        </div>
      ) : null}
    </section>
  );
}
