import { z } from "zod";

/**
 * A project's applications: the products it contains (web app, mobile app,
 * admin…). An application is project-wide: the design canvas, planning and
 * tickets all refer to one by its id. They live in the project's
 * configuration under `applications`; a project with none has one implicit
 * application, so single-app projects need no setup.
 */
export const APPLICATION_NAME_MAX = 60;
export const APPLICATIONS_MAX = 20;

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

/** The applications stored in a project's configuration, dropping anything malformed. */
export function projectApplications(configuration: unknown): ProjectApplication[] {
  const raw = configuration && typeof configuration === "object" ? (configuration as Record<string, unknown>).applications : null;
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const found: ProjectApplication[] = [];
  for (const entry of raw) {
    const parsed = ProjectApplicationSchema.safeParse(entry);
    if (parsed.success && !seen.has(parsed.data.id)) {
      seen.add(parsed.data.id);
      found.push(parsed.data);
    }
  }
  return found;
}

/** An id for a new application named `name`, unused among `taken`. */
export function newApplicationId(name: string, taken: ProjectApplication[]): string {
  const base = name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 32) || "app";
  const used = new Set(taken.map((app) => app.id));
  let id = base;
  for (let n = 2; used.has(id); n++) id = `${base}-${n}`;
  return id;
}

/** The application with `id` in a project's configuration, or null. */
export function projectApplication(configuration: unknown, id: string | null | undefined): ProjectApplication | null {
  if (!id) return null;
  return projectApplications(configuration).find((app) => app.id === id) ?? null;
}
