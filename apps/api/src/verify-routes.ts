import { stat } from "node:fs/promises";
import type { FastifyInstance, FastifyRequest } from "fastify";
import type { Db } from "./db";
import { effectiveConfiguration } from "./domain/app-settings";
import { forgeTerminalMessage } from "./domain/forge-workspace";
import { projectPlaybook } from "./domain/project-playbook";
import type { RepoManager } from "./domain/repo-manager";
import type { StepRunManager } from "./domain/step-runs";
import type { VerifyActivity } from "./domain/checkout-provisioning";
import { stepArgv, verifySteps, workerCommands } from "./domain/verify-steps";

type Row = Record<string, any>;

/**
 * A finished task's run, build and test steps, and running one on this machine.
 * What a step runs is read from the project's playbook here, never from the request.
 */
export function registerVerifyRoutes(
  app: FastifyInstance,
  deps: { db: Db; repos: RepoManager; stepRuns: StepRunManager; verifyActivity: VerifyActivity },
) {
  const { db, repos, stepRuns, verifyActivity } = deps;

  const load = async (workstreamId: string) => {
    const ws = await db.one<Row>(
      `select w.id, w.workspace_mode, p.configuration,
              (select rt.name from runs r join runtimes rt on rt.id = r.runtime_id
                where r.workstream_id = w.id order by r.created_at desc limit 1) as runtime_name,
              (select r.id from runs r where r.workstream_id = w.id order by r.created_at desc limit 1) as run_id
         from workstreams w join projects p on p.id = w.project_id where w.id = $1`,
      [workstreamId],
    );
    if (!ws) return null;
    const rows = ws.run_id
      ? await db.rows<Row>(`select payload from events where run_id = $1 and type = 'tool.call' order by seq asc`, [ws.run_id])
      : [];
    const steps = verifySteps(
      projectPlaybook(await effectiveConfiguration(db, ws.configuration)),
      workerCommands(rows.map((row) => ({ payload: row.payload }))),
    );
    const checkout = repos.homePath(workstreamId);
    let unavailable: string | null = null;
    if (ws.workspace_mode === "forge") {
      unavailable = forgeTerminalMessage(ws.runtime_name ? String(ws.runtime_name) : null);
    } else if (!(await stat(checkout).catch(() => null))?.isDirectory()) {
      unavailable = "The checkout for this run could not be located. Local execution is unavailable.";
    }
    return { steps, checkout, unavailable };
  };

  app.get("/api/workstreams/:id/verify-steps", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const loaded = await load(req.params.id);
    if (!loaded) return reply.code(404).send({ error: "not found" });
    return { steps: loaded.steps, checkout: loaded.checkout, unavailable: loaded.unavailable };
  });

  app.post(
    "/api/workstreams/:id/verify-steps/:step/run",
    async (req: FastifyRequest<{ Params: { id: string; step: string } }>, reply) => {
      const loaded = await load(req.params.id);
      if (!loaded) return reply.code(404).send({ error: "not found" });
      if (loaded.unavailable) return reply.code(400).send({ error: loaded.unavailable });
      const step = loaded.steps.find((candidate) => candidate.id === req.params.step);
      if (!step) return reply.code(400).send({ error: "This run has no such step." });
      const run = stepRuns.start({
        workstreamId: req.params.id,
        stepId: step.id,
        argv: stepArgv(step),
        command: step.command,
        cwd: loaded.checkout,
      });
      return { run };
    },
  );

  /** What the reviewer's `workstream.verify` is doing now: preparing a checkout, running, or nothing. */
  app.get("/api/workstreams/:id/verify-status", async (req: FastifyRequest<{ Params: { id: string } }>) =>
    verifyActivity.view(req.params.id),
  );

  app.get(
    "/api/step-runs/:id",
    async (req: FastifyRequest<{ Params: { id: string }; Querystring: { after?: string } }>, reply) => {
      const after = Math.max(0, Number.parseInt(req.query.after ?? "0", 10) || 0);
      const read = stepRuns.read(req.params.id, after);
      if (!read) return reply.code(404).send({ error: "not found" });
      return read;
    },
  );

  app.delete("/api/step-runs/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const run = stepRuns.stop(req.params.id);
    if (!run) return reply.code(404).send({ error: "not found" });
    return { run };
  });
}
