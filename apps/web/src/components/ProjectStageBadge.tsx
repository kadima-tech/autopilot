import { PROJECT_STAGE_LABELS, type ProjectStage } from "@autopilot/contracts";

/** The one place the portfolio's stage vocabulary becomes visible. */
export function ProjectStageBadge({ stage }: { stage: ProjectStage }) {
  return (
    <span className={`stage-badge ${stage}`} title={`Project stage: ${PROJECT_STAGE_LABELS[stage]}`}>
      <span className="stage-badge-dot" />
      {PROJECT_STAGE_LABELS[stage]}
    </span>
  );
}
