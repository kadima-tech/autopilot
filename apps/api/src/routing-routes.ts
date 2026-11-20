import type { FastifyInstance, FastifyRequest } from "fastify";
import { configRecord, projectHarnessPolicy, type RoutingSample } from "@autopilot/contracts";
import type { Db } from "./db";
import {
  archiveRoutingPolicy,
  createRoutingPolicy,
  dryRunPolicyDraft,
  getRoutingPolicy,
  listRoutingPolicies,
  loadRoutingCatalog,
  loadRoutingNodeKinds,
  loadRoutingSelection,
  parsePolicyDraft,
  saveRoutingSelection,
  updateRoutingPolicy,
  validatePolicyDraft,
} from "./domain/routing";
import { effectiveConfiguration } from "./domain/app-settings";

type Row = Record<string, any>;

function projectIdFrom(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function policyBody(value: unknown): { projectId: string; policy: unknown } {
  const body = configRecord(value);
  const projectId = projectIdFrom(body.projectId);
  // Accept both `{ projectId, policy: {...} }` and a flat policy payload.
  const policy = body.policy !== undefined ? body.policy : body;
  return { projectId, policy };
}

function sampleFrom(value: unknown): RoutingSample {
  const row = configRecord(value);
  const task = configRecord(row.task);
  return {
    prompt: typeof row.prompt === "string" ? row.prompt : "",
    task: {
      title: typeof task.title === "string" ? task.title : "",
      objective: typeof task.objective === "string" ? task.objective : "",
      risk: typeof task.risk === "string" && task.risk ? task.risk : "low",
      ...(typeof task.projectId === "string" && task.projectId ? { projectId: task.projectId } : {}),
      ...(Array.isArray(task.tags) ? { tags: task.tags.filter((tag): tag is string => typeof tag === "string") } : {}),
    },
  };
}

/**
 * Served by the Rust server (apps/server/src/routes/routing.rs); these
 * handlers are the reference it is held to until the TypeScript API goes.
 * Change both together: `cargo test -p autopilot-server` compares them on
 * every route (tests/parity.rs) and fails when they answer differently.
 *
 * The routing authoring endpoints. Every validation and dry run goes through
 * the shared contract engine, so the native canvas, the ordered form and the
 * control plane cannot drift.
 */
export function registerRoutingRoutes(app: FastifyInstance, db: Db) {
  app.get("/api/routing/node-kinds", async () => ({ nodeKinds: loadRoutingNodeKinds() }));

  app.get(
    "/api/routing/catalog",
    async (req: FastifyRequest<{ Querystring: { projectId?: string } }>, reply) => {
      const projectId = projectIdFrom(req.query.projectId);
      if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
      const project = await db.one<Row>(`select id, configuration from projects where id = $1`, [projectId]);
      if (!project) return reply.code(404).send({ ok: false, error: "Unknown project." });
      const catalog = await loadRoutingCatalog(db);
      return {
        catalog: Object.values(catalog),
        allowedHarnesses: projectHarnessPolicy(await effectiveConfiguration(db, project.configuration)).allowedHarnesses,
      };
    },
  );

  app.get(
    "/api/routing/policies",
    async (req: FastifyRequest<{ Querystring: { projectId?: string } }>, reply) => {
      const projectId = projectIdFrom(req.query.projectId);
      if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
      const project = await db.one<Row>(`select id from projects where id = $1`, [projectId]);
      if (!project) return reply.code(404).send({ ok: false, error: "Unknown project." });
      return {
        policies: await listRoutingPolicies(db, projectId),
        selection: await loadRoutingSelection(db, projectId),
      };
    },
  );

  app.get("/api/routing/policies/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const policy = await getRoutingPolicy(db, req.params.id);
    if (!policy) return reply.code(404).send({ ok: false, error: "Unknown routing policy." });
    return { policy };
  });

  app.post("/api/routing/policies", async (req: FastifyRequest<{ Body: unknown }>, reply) => {
    const { projectId, policy } = policyBody(req.body);
    if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
    const result = await createRoutingPolicy(db, projectId, policy);
    if (!result.ok) return reply.code(400).send({ ok: false, error: result.error, report: result.report });
    return { ok: true, policy: result.policy };
  });

  app.put("/api/routing/policies/:id", async (req: FastifyRequest<{ Params: { id: string }; Body: unknown }>, reply) => {
    const body = configRecord(req.body);
    const policy = body.policy !== undefined ? body.policy : req.body;
    const result = await updateRoutingPolicy(db, req.params.id, policy);
    if (!result.ok) return reply.code(400).send({ ok: false, error: result.error, report: result.report });
    return { ok: true, policy: result.policy };
  });

  app.delete("/api/routing/policies/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const result = await archiveRoutingPolicy(db, req.params.id);
    if (!result.ok) return reply.code(400).send({ ok: false, error: result.error });
    return { ok: true };
  });

  app.post("/api/routing/policies/validate", async (req: FastifyRequest<{ Body: unknown }>, reply) => {
    const { projectId, policy } = policyBody(req.body);
    if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
    return validatePolicyDraft(db, projectId, policy);
  });

  app.post("/api/routing/policies/dry-run", async (req: FastifyRequest<{ Body: unknown }>, reply) => {
    const { projectId, policy } = policyBody(req.body);
    if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
    const body = configRecord(req.body);
    const draft = { ...configRecord(policy) };
    if (!draft.name) draft.name = parsePolicyDraft(policy).name || "Draft policy";
    return dryRunPolicyDraft(db, projectId, draft, sampleFrom(body.sample));
  });

  app.get(
    "/api/routing/selection",
    async (req: FastifyRequest<{ Querystring: { projectId?: string } }>, reply) => {
      const projectId = projectIdFrom(req.query.projectId);
      if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
      const project = await db.one<Row>(`select id from projects where id = $1`, [projectId]);
      if (!project) return reply.code(404).send({ ok: false, error: "Unknown project." });
      return { selection: await loadRoutingSelection(db, projectId) };
    },
  );

  app.put("/api/routing/selection", async (req: FastifyRequest<{ Body: unknown }>, reply) => {
    const body = configRecord(req.body);
    const projectId = projectIdFrom(body.projectId);
    if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
    const selection = configRecord(body.selection);
    const mode = selection.mode === "policy" ? "policy" : "automatic";
    const result = await saveRoutingSelection(db, projectId, {
      mode,
      policyId: typeof selection.policyId === "string" ? selection.policyId : null,
      ...(typeof selection.accountId === "string" ? { accountId: selection.accountId } : {}),
    });
    if (!result.ok) return reply.code(400).send({ ok: false, error: result.error });
    return { ok: true, selection: result.selection };
  });
}
