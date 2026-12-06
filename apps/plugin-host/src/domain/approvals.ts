/**
 * Platform approval rules.
 *
 * Approvals belong to Autopilot, not to the harness. A harness has no human to
 * ask mid-run, so its own prompts either stall the run or get bypassed with a
 * blanket "allow everything" flag. The control plane records the decision
 * before the run starts, and the run lifecycle follows from that record.
 *
 * Keeping the decision pure and in one place matters: task creation, retry and
 * follow-up runs all have to answer "may this run start?" the same way.
 */

/** Risk levels that may not start without a recorded human decision. */
export function riskRequiresApproval(risk: string): boolean {
  return risk === "high" || risk === "critical";
}

/**
 * Whether a task needs an execution approval.
 *
 * A caller may ask for approval on any risk, but may never switch the
 * high/critical gate off: otherwise `requiresApproval: false` in a request is
 * enough to bypass the one security gate the platform owns.
 */
export function requiresExecutionApproval(risk: string, requested?: boolean | null): boolean {
  return requested === true || riskRequiresApproval(risk);
}

/**
 * Carry the existing gate forward when a retry or follow-up reuses a task.
 *
 * Retrying a failed run is still executing the same risky task, and a
 * follow-up message is still work on the same branch. Neither may quietly turn
 * a high-risk task into an ungated one.
 */
export function continuationRequiresApproval(
  previous: { risk?: unknown; requires_approval?: unknown } | null | undefined,
): boolean {
  return requiresExecutionApproval(String(previous?.risk ?? "low"), previous?.requires_approval === true);
}

/**
 * Whether resolving this approval changes a run's lifecycle.
 *
 * Only an `execute` approval owns a run. Tool or review approvals (a later
 * extension) must record the decision without queueing or cancelling work.
 */
export function approvalGatesRun(action: string | null | undefined): boolean {
  return action === "execute";
}
