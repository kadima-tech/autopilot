import { z } from "zod";

/**
 * A project's applications: the products it contains (web app, mobile app,
 * admin…). An application is project-wide: the design canvas, planning and
 * tickets all refer to one by its id. They live in the project's
 * configuration under `applications`; a project with none has one implicit
 * application, so single-app projects need no setup.
 */
export const APPLICATION_NAME_MAX = 60;

/**
 * The schema of an application id, as tickets, canvas rooms and commands name
 * one. A function so it is a building block, not a contract of its own.
 */
export const applicationIdSchema = () => z.string().trim().min(1).max(64);

export const ProjectApplicationSchema = z.object({
  id: applicationIdSchema(),
  name: z.string().trim().min(1).max(APPLICATION_NAME_MAX),
  /**
   * The project repository the application's code lives in. Absent means the
   * project's only (or first) repository, so a single-app project needs none.
   */
  repoId: z.string().trim().min(1).max(64).optional(),
});
export type ProjectApplication = z.infer<typeof ProjectApplicationSchema>;
