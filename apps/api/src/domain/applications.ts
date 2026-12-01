import { projectApplication, projectApplications, type ProjectApplication } from "@autopilot/contracts";
import type { Db } from "../db";
import { parseJson } from "./project-integrations";

type Row = Record<string, any>;

/** A project repository as an application names it. */
export interface ApplicationRepo {
  id: string;
  name: string;
  remoteUrl: string | null;
  defaultBranch: string | null;
}

/** One of the project's applications with the repository it lives in, when it names one. */
export interface ResolvedApplication {
  application: ProjectApplication;
  repo: ApplicationRepo | null;
}

function repoFromRow(row: Row | null): ApplicationRepo | null {
  if (!row) return null;
  return {
    id: String(row.id),
    name: String(row.name),
    remoteUrl: typeof row.remote_url === "string" && row.remote_url.trim() ? row.remote_url.trim() : null,
    defaultBranch: typeof row.default_branch === "string" && row.default_branch ? row.default_branch : null,
  };
}

/**
 * The project's applications with their repositories, in the configured
 * order. Empty means the project has one implicit application.
 */
export async function resolvedApplications(db: Db, projectId: string): Promise<ResolvedApplication[]> {
  const project = await db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
  const applications = projectApplications(parseJson(project?.configuration));
  if (!applications.length) return [];
  const repos = await db.rows<Row>(`select id, name, remote_url, default_branch from repos where project_id = $1`, [projectId]);
  const byId = new Map(repos.map((row) => [String(row.id), row]));
  return applications.map((application) => ({
    application,
    repo: application.repoId ? repoFromRow(byId.get(application.repoId) ?? null) : null,
  }));
}

/** The application `applicationId` names in the project, with its repository; null when it names none. */
export async function resolvedApplication(db: Db, projectId: string, applicationId: string | null | undefined): Promise<ResolvedApplication | null> {
  if (!applicationId) return null;
  const project = await db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
  const application = projectApplication(parseJson(project?.configuration), applicationId);
  if (!application) return null;
  const repo = application.repoId
    ? await db.one<Row>(`select id, name, remote_url, default_branch from repos where id = $1 and project_id = $2`, [application.repoId, projectId])
    : null;
  return { application, repo: repoFromRow(repo) };
}

/**
 * The application a ticket's work belongs to: its own, or for a design
 * ticket without one, the feature ticket's it serves.
 */
export async function ticketApplication(db: Db, taskId: string): Promise<ResolvedApplication | null> {
  const row = await db.one<Row>(
    `select t.project_id, coalesce(t.application_id, f.application_id) as application_id
       from project_tasks t left join project_tasks f on f.id = t.design_for_task_id
      where t.id = $1`,
    [taskId],
  );
  if (!row?.application_id) return null;
  return resolvedApplication(db, String(row.project_id), String(row.application_id));
}
