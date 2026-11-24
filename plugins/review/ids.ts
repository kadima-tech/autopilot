/** The container a project opts into. Installing the plugin does not add it. */
export const REVIEW_AGENT = "autopilot.review/agent";
export const REVIEW_CAPABILITY = "review";
export const REVIEW_SUBSCRIBES = ["pr.opened", "pr.updated", "ci.status_changed"] as const;
export const REVIEW_EMITS = ["work.state_changed", "ticket.ready"] as const;
