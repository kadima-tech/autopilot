import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import {
  TOOL_ROLES,
  ToolDefinitionInputSchema,
  ToolDefinitionUpdateSchema,
  ToolGrantInputSchema,
  type ToolRole,
} from "@autopilot/contracts";
import type { Db } from "./db";
import {
  createToolDefinition,
  effectiveToolGrants,
  listToolDefinitions,
  loadToolDefinitionRow,
  revokeToolGrant,
  setToolGrant,
  toolSecretRefs,
  updateToolDefinition,
} from "./domain/tools";

type Params = Record<string, string>;

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function invalid(reply: FastifyReply, error: unknown) {
  return reply.code(400).send({ ok: false, error: errorMessage(error) });
}

function projectIdFrom(query: unknown): string | null {
  const value = (query as Record<string, unknown> | undefined)?.projectId;
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

/**
 * Served by the Rust server (apps/server/src/routes/tools.rs); these handlers
 * are the reference it is held to until the TypeScript API goes. Change both
 * together: `cargo test -p autopilot-server` compares them on every route
 * (tests/parity.rs) and fails when they answer differently.
 *
 * Shared tool management.
 *
 * The routes are project-editor shaped: the library is install-wide, while the
 * read includes this project's secret availability and grants. Definitions and
 * grants never return a secret value; only a ref and a boolean.
 */
export function registerToolRoutes(app: FastifyInstance, db: Db) {
  app.get("/api/tools", async (req) => {
    const projectId = projectIdFrom(req.query);
    return { tools: await listToolDefinitions(db, { projectId }) };
  });

  app.get("/api/tools/roles", async () => ({
    roles: TOOL_ROLES,
  }));

  app.get("/api/tools/secrets", async (req) => {
    const projectId = projectIdFrom(req.query);
    return { refs: await toolSecretRefs(db, projectId) };
  });

  app.get("/api/tools/effective", async (req, reply) => {
    const projectId = projectIdFrom(req.query);
    const role = String((req.query as Params | undefined)?.role ?? "");
    if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
    if (!TOOL_ROLES.includes(role as ToolRole)) {
      return reply.code(400).send({ ok: false, error: `Unknown agent role "${role}"` });
    }
    return { grants: await effectiveToolGrants(db, { projectId, role: role as ToolRole }) };
  });

  app.post("/api/tools", async (req, reply) => {
    const parsed = ToolDefinitionInputSchema.safeParse(req.body ?? {});
    if (!parsed.success) return invalid(reply, parsed.error.issues[0]?.message ?? "Invalid tool definition");
    try {
      return { ok: true, tool: await createToolDefinition(db, parsed.data) };
    } catch (err) {
      return invalid(reply, err);
    }
  });

  app.put("/api/tools/:id", async (req: FastifyRequest<{ Params: Params }>, reply) => {
    const parsed = ToolDefinitionUpdateSchema.safeParse(req.body ?? {});
    if (!parsed.success) return invalid(reply, parsed.error.issues[0]?.message ?? "Invalid tool definition");
    const existing = await loadToolDefinitionRow(db, req.params.id);
    if (!existing) return reply.code(404).send({ ok: false, error: "Unknown tool definition." });
    try {
      return { ok: true, ...(await updateToolDefinition(db, req.params.id, parsed.data)) };
    } catch (err) {
      return invalid(reply, err);
    }
  });

  app.post("/api/tools/:id/grants", async (req: FastifyRequest<{ Params: Params }>, reply) => {
    const parsed = ToolGrantInputSchema.safeParse(req.body ?? {});
    if (!parsed.success) return invalid(reply, parsed.error.issues[0]?.message ?? "Invalid tool grant");
    const existing = await loadToolDefinitionRow(db, req.params.id);
    if (!existing) return reply.code(404).send({ ok: false, error: "Unknown tool definition." });
    try {
      return { ok: true, grant: await setToolGrant(db, req.params.id, parsed.data) };
    } catch (err) {
      return invalid(reply, err);
    }
  });

  app.delete(
    "/api/tools/:id/grants/:grantId",
    async (req: FastifyRequest<{ Params: Params }>, reply) => {
      const grant = await db.one<{ id: string }>(
        `select id from tool_grants where id = $1 and tool_id = $2`,
        [req.params.grantId, req.params.id],
      );
      if (!grant) return reply.code(404).send({ ok: false, error: "Unknown tool grant." });
      try {
        return { ok: true, grant: await revokeToolGrant(db, req.params.grantId) };
      } catch (err) {
        return invalid(reply, err);
      }
    },
  );
}
