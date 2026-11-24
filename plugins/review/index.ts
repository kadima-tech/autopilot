/**
 * Review classification and routing. Not a workflow node and not a chat surface.
 *
 * `classifyChange` scores a set of paths. `routeReview` turns a signal plus the
 * previous decision into the next auditable step. `reviewWorkflowEvent` is what
 * the node container runs when a project links `pr.opened`, `pr.updated`, or
 * `ci.status_changed` to `autopilot.review/agent`.
 */

export { classifyChange, type Classification } from "./classify";
export { REVIEW_AGENT, REVIEW_CAPABILITY, REVIEW_EMITS, REVIEW_SUBSCRIBES, reviewWorkflowEvent, signalFromWorkflowEvent } from "./events";
export {
  ReviewAction,
  ReviewBoardStatus,
  ReviewCiScope,
  ReviewCiStatus,
  ReviewDecisionRecordSchema,
  ReviewPackageCi,
  ReviewReasonSchema,
  ReviewRisk,
  ReviewSignalKind,
  ReviewSignalSchema,
  ReviewState,
  ReviewVerdictOutcome,
  ReviewVerdictSchema,
  ReviewWorkPackageSchema,
  type ReviewDecisionRecord,
  type ReviewReason,
  type ReviewSignal,
  type ReviewVerdict,
  type ReviewWorkPackage,
} from "./model";
export { defaultReviewPolicy, parseReviewPolicy, ReviewPolicySchema, type ReviewPolicy } from "./policy";
export { routeReview, type RouteInput } from "./route";
export { DEFAULT_RISK_RULES } from "./rules";
