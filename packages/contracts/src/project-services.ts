/**
 * A project's supporting services (a database, first of all), declared in the
 * regular docker-compose file committed in its repository. The file stays a
 * plain compose file that works unchanged with `docker compose`; Autopilot's
 * settings for a service are its `x-autopilot` key, which `docker compose`
 * ignores:
 *
 * ```yaml
 * services:
 *   db:
 *     image: postgres:17-alpine
 *     ports: ["5432:5432"]
 *     x-autopilot:
 *       share: true        # one container per computer, a database per workstream (the default for postgres, mysql, mariadb)
 *       env: DATABASE_URL  # the variable a run's connection URL is put in (the default)
 * ```
 *
 * `x-autopilot: true` takes the defaults; `share: false` gives each workstream
 * a container of its own, for any image; `engine: postgres|mysql` names the
 * engine of a custom image. The source of truth is
 * `crates/contracts/src/project_services.rs`; these types are for the docs.
 */

export const PROJECT_SERVICE_STATES = ["starting", "running", "stopped", "failed", "unused"] as const;
export type ProjectServiceState = (typeof PROJECT_SERVICE_STATES)[number];

/** One service, as the app shows it. Never holds a credential. */
export interface ProjectServiceView {
  name: string;
  image: string | null;
  /** Autopilot runs it for the project's workstreams. */
  managed: boolean;
  /** One container for every workstream, each with its own database in it. */
  shared: boolean;
  engine: "postgres" | "mysql" | null;
  /** The variable a run finds its connection URL in. */
  env: string | null;
  state: ProjectServiceState;
  /** Why it is not run, or why it failed to start. */
  detail: string | null;
  /** The workstreams holding an assignment in it. */
  workstreams: string[];
  /** How many containers run it. */
  containers: number;
  /** The computers it runs on, by name. */
  runtimes: string[];
}

/**
 * `GET /api/projects/{id}/services`, and what a worker reports for one
 * project (`services.report`).
 */
export interface ProjectServicesView {
  projectId: string;
  /** The compose file, relative to the repository root; null when the project has none. */
  file: string | null;
  /** What is wrong with the file itself. */
  problem: string | null;
  services: ProjectServiceView[];
}
