import type { FastifyInstance, FastifyRequest } from "fastify";
import type { McpService } from "./domain/mcp";
import { handleMcpRequest } from "./mcp-protocol";

/**
 * `POST /api/mcp`, the protocol. The client and grant settings routes and
 * `GET /api/mcp` are the Rust server's (apps/server/src/routes/mcp.rs).
 *
 * The endpoint accepts only a client's bearer token, and never an implicit
 * client: no token, no call.
 */
export function registerMcpRoutes(app: FastifyInstance, mcp: McpService) {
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
}
