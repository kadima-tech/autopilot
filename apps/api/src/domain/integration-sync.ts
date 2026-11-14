import type { Db } from "../db";
import {
  syncAllGithubIntegrations,
  syncGithubProject,
  type GithubSyncSummary,
} from "./github";
import {
  syncAllLinearIntegrations,
  syncLinearProject,
  type LinearSyncSummary,
} from "./linear";

type Row = Record<string, any>;

export type IntegrationSyncSummary = LinearSyncSummary | GithubSyncSummary;

export interface ProjectIntegrationSyncResult {
  projectId: string;
  integrations: IntegrationSyncSummary[];
  errors: string[];
}

/**
 * Sync one connection, or every enabled connection on a project.
 *
 * Dispatch is by stored provider, not by a hard-coded call site: the Linear and
 * GitHub drivers keep their own transport and config rules, while the command
 * path and the poll timer share this one entry point. A stored row with an
 * unknown provider reports a readable error instead of disappearing.
 */
export async function syncProjectIntegrations(
  db: Db,
  projectId: string,
  options: {
    integrationId?: string;
    fetchImpl?: any;
    env?: NodeJS.ProcessEnv;
    maxIssues?: number;
    notify?: () => void;
  } = {},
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
  // One manual sync is one board refresh, even when both drivers run.
  let notified = false;
  const notify = () => {
    if (notified) return;
    notified = true;
    options.notify?.();
  };

  for (const provider of providers) {
    if (provider !== "linear" && provider !== "github") {
      result.errors.push(`Unsupported integration provider: ${provider}`);
    }
  }

  if (providers.has("linear")) {
    const linear = await syncLinearProject(db, projectId, {
      ...(options.integrationId ? { integrationId: options.integrationId } : {}),
      ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
      ...(options.env ? { env: options.env } : {}),
      ...(options.maxIssues === undefined ? {} : { maxIssues: options.maxIssues }),
      notify,
    });
    result.integrations.push(...linear.integrations);
    result.errors.push(...linear.errors);
  }

  if (providers.has("github")) {
    const github = await syncGithubProject(db, projectId, {
      ...(options.integrationId ? { integrationId: options.integrationId } : {}),
      ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
      ...(options.env ? { env: options.env } : {}),
      ...(options.maxIssues === undefined ? {} : { maxIssues: options.maxIssues }),
      notify,
    });
    result.integrations.push(...github.integrations);
    result.errors.push(...github.errors);
  }

  return result;
}

/**
 * Poll every enabled tracker connection.
 *
 * The two drivers are called separately so a GitHub outage cannot stop Linear
 * (and vice versa). The board is notified once, after both have run, which
 * keeps a poll pass from producing two identical refreshes.
 */
export async function syncAllIntegrations(
  db: Db,
  options: { fetchImpl?: any; env?: NodeJS.ProcessEnv; notify?: () => void } = {},
): Promise<{ projects: number; integrations: number; errors: string[] }> {
  const linear = await syncAllLinearIntegrations(db, {
    ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
    ...(options.env ? { env: options.env } : {}),
    notify: undefined,
  });
  const github = await syncAllGithubIntegrations(db, {
    ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
    ...(options.env ? { env: options.env } : {}),
    notify: undefined,
  });
  const integrations = linear.integrations + github.integrations;
  if (integrations > 0) options.notify?.();
  // The per-driver summaries count projects separately; ask once for the union
  // so a project with both trackers is not counted twice.
  const counted = await db.one<Row>(
    `select count(distinct project_id)::int as n from project_integrations
      where enabled = true and provider in ('linear', 'github')`,
  );
  return {
    projects: Number(counted?.n ?? 0),
    integrations,
    errors: [...linear.errors, ...github.errors],
  };
}
