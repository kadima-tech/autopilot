/**
 * Resolving what a change request should say.
 *
 * The agent's own request wins when it made one. Otherwise the platform falls
 * back to the workstream and run, so a completed run still becomes a reviewable
 * PR even if the harness never called the tool. Keeping this pure makes the
 * precedence testable without a database or a provider.
 */

export interface ChangeRequestSource {
  title: string;
  objective?: string | null;
  summary?: string | null;
  branch?: string | null;
  stats?: {
    filesChanged?: number;
    additions?: number;
    deletions?: number;
  } | null;
}

export interface RequestedChange {
  title?: string | null;
  body?: string | null;
  draft?: boolean | null;
}

export interface ResolvedChangeRequest {
  title: string;
  body: string;
  draft: boolean;
}

/** The same shape the platform has always used for a run's review body. */
export function defaultChangeBody(source: ChangeRequestSource): string {
  const stats = source.stats ?? {};
  return [
    source.objective ? `${source.objective}` : "",
    "",
    `**Run:** ${source.summary || "completed"}`,
    `**Diff:** ${stats.filesChanged ?? 0} files, +${stats.additions ?? 0} −${stats.deletions ?? 0}`,
    ...(source.branch ? [`**Branch:** \`${source.branch}\``] : []),
    "",
    "_Opened by Autopilot._",
  ].join("\n");
}

export function resolveChangeRequest(
  source: ChangeRequestSource,
  requested?: RequestedChange | null,
): ResolvedChangeRequest {
  const title = requested?.title?.trim() || source.title;
  const body = requested?.body?.trim() ? requested.body : defaultChangeBody(source);
  return { title, body, draft: Boolean(requested?.draft) };
}

/** Why Autopilot closed the change request of a workstream the user archived. */
export function archivedChangeComment(workstreamTitle: string): string {
  return [
    `Closed by Autopilot: the workstream "${workstreamTitle}" that opened this was archived, so the work is no longer going ahead here.`,
    "",
    "Restoring the workstream does not reopen this; reopen it here if the change is still wanted.",
  ].join("\n");
}

/** Why Autopilot closed the change request of a workstream that continues in a new one. */
export function continuedChangeComment(nextTitle: string): string {
  return [
    `Closed by Autopilot: this work continues in the new workstream "${nextTitle}", which opens its own change when it is ready.`,
    "",
    "Reopen this here if it should still be reviewed on its own.",
  ].join("\n");
}
