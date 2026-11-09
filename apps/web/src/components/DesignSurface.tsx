import { useEffect, useState } from "react";
import type { DesignReviewSummary, DesignReviewView, ProjectView } from "@autopilot/contracts";
import { fetchDesignCapabilities, fetchDesignReviews } from "../lib/api";
import { relativeTime } from "../lib/api";
import { DesignReview } from "./DesignReview";
import { DesignReviewDialog } from "./DesignReviewDialog";
import * as I from "./icons";

const STATUS_LABEL: Record<DesignReviewSummary["status"], string> = {
  in_progress: "In progress",
  approved: "Spec approved",
  handed_off: "Handed off",
  blocked: "Blocked",
};

function gateLabel(review: DesignReviewSummary): string {
  if (review.awaitingGate) return review.awaitingGate.toUpperCase();
  if (review.status === "handed_off") return "handed off";
  if (review.status === "approved") return "G3 approved";
  return review.stage;
}

export function DesignSurface({
  project,
  focusReviewId,
}: {
  project: ProjectView;
  focusReviewId?: string | null;
}) {
  const [reviews, setReviews] = useState<DesignReviewSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(focusReviewId ?? null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [modeSummary, setModeSummary] = useState<Array<{ label: string; available: boolean; reason: string }>>([]);

  const refresh = async () => {
    const result = await fetchDesignReviews({ projectId: project.id });
    if (!result.ok || !result.reviews) {
      setError(result.error ?? "Could not read design reviews.");
    } else {
      setError(null);
      setReviews(result.reviews);
    }
    setLoading(false);
  };

  useEffect(() => {
    setSelectedId(focusReviewId ?? null);
  }, [focusReviewId]);

  useEffect(() => {
    void refresh();
    void fetchDesignCapabilities(project.id).then((result) => {
      if (result.ok && result.capabilities) {
        setModeSummary(
          result.capabilities.modes.map((mode) => ({
            label: mode.label,
            available: mode.available,
            reason: mode.reason,
          })),
        );
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [project.id]);

  const openReview = (review: DesignReviewView | DesignReviewSummary) => {
    setSelectedId(review.id);
    void refresh();
  };

  if (selectedId) {
    return (
      <div className="design-surface">
        <DesignReview reviewId={selectedId} onClose={() => setSelectedId(null)} />
      </div>
    );
  }

  return (
    <div className="design-surface">
      <header className="design-surface-head">
        <div>
          <h2 className="design-surface-title">
            <I.IconSparkles size={15} />
            Design
          </h2>
          <p className="hint">
            One project-level review record. Brief → Critique → Directions → Spec → Handoff with exactly
            three human gates. Reviews never start a worker.
          </p>
        </div>
        <button className="btn primary" onClick={() => setDialogOpen(true)}>
          <I.IconPlus size={12} />
          New design review
        </button>
      </header>

      <div className="design-mode-strip" aria-label="Output mode availability">
        {modeSummary.map((mode) => (
          <span className="design-mode-chip" key={mode.label} data-available={mode.available} title={mode.reason}>
            <span className={`status-dot ${mode.available ? "green" : "dim"}`} />
            {mode.label}
            {!mode.available ? <span className="tag muted">unavailable</span> : null}
          </span>
        ))}
      </div>

      {error ? <div className="banner">{error}</div> : null}

      {loading ? (
        <div className="empty-note">Loading design reviews…</div>
      ) : reviews.length === 0 ? (
        <div className="design-surface-empty">
          <I.IconSparkles size={22} />
          <p>No design reviews for this project yet.</p>
          <p className="hint">
            Start one here, or open any planning ticket and use <strong>Start design review</strong>.
            The review is attached to this project either way.
          </p>
        </div>
      ) : (
        <div className="design-review-list">
          {reviews.map((review) => (
            <button className="design-review-row" key={review.id} onClick={() => setSelectedId(review.id)}>
              <span className={`status-dot ${review.status === "handed_off" || review.status === "approved" ? "green" : review.status === "blocked" ? "red" : "amber"}`} />
              <span className="design-review-row-main">
                <span className="design-review-row-title">{review.title}</span>
                <span className="design-review-row-meta">
                  {STATUS_LABEL[review.status]} · {review.modeLabel} · {review.packName ?? "Built-in prompts"}
                  {review.projectTaskTitle ? ` · ${review.projectTaskTitle}` : ""}
                </span>
              </span>
              <span className="tag">{gateLabel(review)}</span>
              <span className="faint">{relativeTime(review.updatedAt)}</span>
              <I.IconChevronRight size={11} />
            </button>
          ))}
        </div>
      )}

      {dialogOpen ? (
        <DesignReviewDialog
          projectId={project.id}
          defaultTitle=""
          defaultBrief=""
          onClose={() => setDialogOpen(false)}
          onStarted={(review) => {
            setDialogOpen(false);
            openReview(review);
          }}
        />
      ) : null}
    </div>
  );
}
