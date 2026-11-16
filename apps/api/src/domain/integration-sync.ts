import type { Db } from "../db";
import { trackerDriver, trackers, type TrackerSyncOptions, type TrackerSyncSummary } from "./trackers";

type Row = Record<string, any>;

export type IntegrationSyncSummary = TrackerSyncSummary;

export interface ProjectIntegrationSyncResult {
  projectId: string;
  integrations: IntegrationSyncSummary[];
  errors: string[];
}

/**
 * Sync one connection, or every enabled connection on a project.
 *
 * Dispatch is by stored provider through the tracker registry: each tracker
 * keeps its own transport and config rules, while the command path and the
 * poll timer share this one entry point. A stored row whose tracker is not in
 * effect (its plugin is off or gone) reports a readable error instead of
 * disappearing.
 */
export async function syncProjectIntegrations(
  db: Db,
  projectId: string,
  options: TrackerSyncOptions = {},
): Promise<ProjectIntegrationSyncResult> {
  const rows = options.integrationId
    ? await db.rows<Row>(
        `select id, provider from project_integrations
          where id = $1 and project_id = $2 and provider not in ('jev','config')`,
        [options.integrationId, projectId],
      )
    : await db.rows<Row>(
        `select id, provider from project_integrations
          where project_id = $1 and enabled = true and provider not in ('jev','config')
          order by created_at asc`,
        [projectId],
      );

  const result: ProjectIntegrationSyncResult = { projectId, integrations: [], errors: [] };
  const providers = new Set(rows.map((row) => String(row.provider)));
  // One manual sync is one board refresh, however many trackers run.
  let notified = false;
  const notify = () => {
    if (notified) return;
    notified = true;
    options.notify?.();
  };

  for (const provider of providers) {
    const driver = trackerDriver(provider);
    if (!driver) {
      result.errors.push(`Unsupported integration provider: ${provider}`);
      continue;
    }
    const synced = await driver.syncProject(db, projectId, {
      ...(options.integrationId ? { integrationId: options.integrationId } : {}),
      ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
      ...(options.env ? { env: options.env } : {}),
      ...(options.maxIssues === undefined ? {} : { maxIssues: options.maxIssues }),
      notify,
    });
    result.integrations.push(...synced.integrations);
    result.errors.push(...synced.errors);
  }

  return result;
}

/**
 * Poll every enabled tracker connection.
 *
 * Each tracker is called separately so one's outage cannot stop another. The
 * board is notified once, after all have run, which keeps a poll pass from
 * producing several identical refreshes.
 */
export async function syncAllIntegrations(
  db: Db,
  options: { fetchImpl?: any; env?: NodeJS.ProcessEnv; notify?: () => void } = {},
): Promise<{ projects: number; integrations: number; errors: string[] }> {
  let integrations = 0;
  const errors: string[] = [];
  const active = trackers();
  for (const driver of active) {
    const synced = await driver.syncAll(db, {
      ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
      ...(options.env ? { env: options.env } : {}),
      notify: undefined,
    });
    integrations += synced.integrations;
    errors.push(...synced.errors);
  }
  if (integrations > 0) options.notify?.();
  // The per-tracker summaries count projects separately; ask once for the
  // union so a project with two trackers is not counted twice.
  const counted = active.length
    ? await db.one<Row>(
        `select count(distinct project_id)::int as n from project_integrations
          where enabled = true and provider = any($1::text[])`,
        [active.map((driver) => driver.provider)],
      )
    : null;
  return { projects: Number(counted?.n ?? 0), integrations, errors };
}
