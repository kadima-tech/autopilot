import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { McpGrantInputSchema, MCP_SCOPES } from "@autopilot/contracts";
import type { Db } from "./db";
import {
  McpRefusal,
  createMcpClient,
  listMcpCalls,
  listMcpClients,
  revokeMcpClient,
  revokeMcpGrant,
  rotateMcpClientToken,
  setMcpGrant,
} from "./domain/mcp-access";
import type { McpService } from "./domain/mcp";
import { handleMcpRequest } from "./mcp-protocol";

function isZodError(err: unknown): err is { issues: Array<{ message?: string }> } {
  return Boolean(err && typeof err === "object" && "name" in err && (err as { name?: string }).name === "ZodError");
}

/**
 * Invalid input reads like every other route's: the first issue's message, not
 * zod's whole issue list as JSON.
 */
function errorMessage(err: unknown): string {
  if (isZodError(err)) return err.issues[0]?.message ?? "Invalid input";
  return err instanceof Error ? err.message : String(err);
}

function errorStatus(err: unknown): number {
  if (err instanceof McpRefusal || isZodError(err)) return 400;
  return 500;
}

function sendError(reply: FastifyReply, err: unknown) {
  return reply.code(errorStatus(err)).send({ ok: false, error: errorMessage(err) });
}

/**
 * The client and grant settings routes and `GET /api/mcp` are served by the
 * Rust server (apps/server/src/routes/mcp.rs); these handlers are the
 * reference it is held to until the TypeScript API goes, and change with it
 * (tests/parity.rs compares them). `POST /api/mcp`, the protocol itself, is
 * still served here.
 *
 * MCP transport plus the small client/grant settings surface.
 *
 * The settings endpoints sit behind the existing single-user local API
 * boundary, exactly like the project and harness settings they extend. The MCP
 * endpoint is the only route in this file that accepts a bearer token, and it
 * never accepts an implicit client: no token, no call.
 */
export function registerMcpRoutes(app: FastifyInstance, db: Db, mcp: McpService) {
  app.get("/api/mcp", async () => ({
    name: "autopilot-mcp",
    transport: "http-json-rpc",
    endpoint: "/api/mcp",
    authentication: "Authorization: Bearer <client token>",
    protocolVersions: ["2025-03-26", "2024-11-05"],
    scopes: MCP_SCOPES,
    /** Tools are discovered after authentication through `tools/list`. */
    discovery: "POST /api/mcp with the initialize and tools/list methods",
  }));

  app.post("/api/mcp", async (req: FastifyRequest<{ Body: unknown }>, reply) => {
    const result = await handleMcpRequest(
      mcp,
      req.headers.authorization,
      req.body,
    );
    if (result.headers) reply.headers(result.headers);
    if (result.body === null) return reply.code(result.status).send();
    return reply.code(result.status).send(result.body);
  });

  // Clients are named and their token is displayed exactly once.
  app.get("/api/mcp/clients", async () => ({ clients: await listMcpClients(db) }));

  app.post(
    "/api/mcp/clients",
    async (req: FastifyRequest<{ Body: unknown }>, reply) => {
      try {
        const created = await createMcpClient(db, req.body ?? {});
        return reply.code(201).send({ ok: true, ...created });
      } catch (err) {
        return sendError(reply, err);
      }
    },
  );

  app.post<{ Params: { id: string } }>("/api/mcp/clients/:id/revoke", async (req, reply) => {
    const revoked = await revokeMcpClient(db, req.params.id);
    if (!revoked) return reply.code(404).send({ ok: false, error: "Unknown or already revoked MCP client." });
    return { ok: true };
  });

  app.post<{ Params: { id: string } }>("/api/mcp/clients/:id/rotate", async (req, reply) => {
    const rotated = await rotateMcpClientToken(db, req.params.id);
    if (!rotated) return reply.code(404).send({ ok: false, error: "Unknown or revoked MCP client." });
    return { ok: true, ...rotated };
  });

  app.put<{ Params: { id: string; projectId: string }; Body: unknown }>(
    "/api/mcp/clients/:id/grants/:projectId",
    async (req, reply) => {
      try {
        const input = McpGrantInputSchema.parse(req.body ?? {});
        return {
          ok: true,
          grant: await setMcpGrant(db, req.params.id, req.params.projectId, input.scopes),
        };
      } catch (err) {
        return sendError(reply, err);
      }
    },
  );

  app.delete<{ Params: { id: string; projectId: string } }>(
    "/api/mcp/clients/:id/grants/:projectId",
    async (req, reply) => {
      const revoked = await revokeMcpGrant(db, req.params.id, req.params.projectId);
      if (!revoked) return reply.code(404).send({ ok: false, error: "No live grant for that client and project." });
      return { ok: true };
    },
  );

  // Attribution is reviewable without reading the database directly.
  app.get<{ Querystring: { clientId?: string; projectId?: string; limit?: string } }>(
    "/api/mcp/calls",
    async (req) => ({
      calls: await listMcpCalls(db, {
        clientId: req.query.clientId?.trim() || undefined,
        projectId: req.query.projectId?.trim() || undefined,
        limit: req.query.limit ? Number(req.query.limit) : undefined,
      }),
    }),
  );
}
