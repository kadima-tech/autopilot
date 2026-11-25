/**
 * A project's stored workflow (`configuration.workflow`), read and saved
 * through `GET`/`PUT /api/projects/:id/workflow`.
 *
 * The Rust server answers these routes itself (`apps/server`, module
 * `project_workflow`). This is the same handler for a control plane that runs
 * this API alone, as the cluster image does; without it the Workflow screen
 * got Fastify's bare "Not Found". Both answer with the same status codes,
 * wording and JSON (`apps/server/tests/parity.rs`).
 *
 * `project.update` keeps the stored workflow when it saves a configuration as
 * a whole (`keepProjectWorkflow`), so this is the only writer.
 */

import {
  PROJECT_WORKFLOW_KEY,
  ProjectWorkflowSchema,
  projectWorkflow,
  type ProjectWorkflowView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import type { EventStore } from "./store";

/** What a route answers: a status and its JSON body. */
export interface ProjectWorkflowAnswer {
  status: number;
  body: Record<string, unknown>;
}

const unknownProject = (): ProjectWorkflowAnswer => ({ status: 404, body: { ok: false, error: "Unknown project." } });

/** The project's workflow, or `null` when there is no such project. */
export async function loadProjectWorkflow(db: Db, projectId: string): Promise<ProjectWorkflowView | null> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  return row ? projectWorkflow(row.configuration) : null;
}

/** `GET /api/projects/:id/workflow`: the saved workflow, or the default. */
export async function readProjectWorkflow(db: Db, projectId: string): Promise<ProjectWorkflowAnswer> {
  const view = await loadProjectWorkflow(db, projectId);
  return view ? { status: 200, body: { ...view } } : unknownProject();
}

/**
 * `PUT /api/projects/:id/workflow` with `{ workflow }`, the document `GET`
 * answers with. A refused workflow is a 400 whose `error` says why and whose
 * `issues` say where; the rest of the configuration is left untouched.
 */
export async function saveProjectWorkflow(
  deps: { db: Db; store: EventStore },
  projectId: string,
  body: unknown,
): Promise<ProjectWorkflowAnswer> {
  const { db, store } = deps;
  if (!(await loadProjectWorkflow(db, projectId))) return unknownProject();
  const document = body && typeof body === "object" ? (body as Record<string, unknown>).workflow : undefined;
  if (document === undefined || document === null) {
    return { status: 400, body: { ok: false, error: "Give the workflow to save as { workflow }." } };
  }
  const parsed = ProjectWorkflowSchema.safeParse(document);
  if (!parsed.success) {
    const issues = parsed.error.issues.map(({ code, path, message }) => ({ code, path, message }));
    return { status: 400, body: { ok: false, error: issues[0]?.message ?? "invalid input", issues } };
  }
  const workflow = parsed.data;
  const saved = await db.one<{ id: string }>(
    `update projects
        set configuration = jsonb_set(
              case when jsonb_typeof(configuration) = 'object' then configuration else '{}'::jsonb end,
              array[$2::text], $3::jsonb),
            updated_at = now()
      where id = $1
    returning id`,
    [projectId, PROJECT_WORKFLOW_KEY, JSON.stringify(workflow)],
  );
  if (!saved) return unknownProject();
  // Open clients re-read projects, as after any other project change.
  store.bus.emit("message", { kind: "projects" });
  const view: ProjectWorkflowView = { workflow, source: "saved" };
  return { status: 200, body: { ...view, ok: true } };
}
