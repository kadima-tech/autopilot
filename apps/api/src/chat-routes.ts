import type { FastifyInstance, FastifyRequest } from "fastify";
import { z } from "zod";
import { ChatSurface, type ChatRef } from "@autopilot/contracts";
import { ChatError, type ChatEngine } from "./domain/chat/engine";

const Query = z.object({
  before: z.coerce.number().int().positive().optional(),
  limit: z.coerce.number().int().min(1).max(1000).default(200),
});

/** GET /api/chat/:surface/:id — one page of any chat as a ChatView; commands go through /api/commands. */
export function registerChatRoutes(app: FastifyInstance, deps: { engine: ChatEngine }) {
  const { engine } = deps;

  app.get(
    "/api/chat/:surface/:id",
    async (req: FastifyRequest<{ Params: { surface: string; id: string }; Querystring: Record<string, string> }>, reply) => {
      const surface = ChatSurface.safeParse(req.params.surface);
      if (!surface.success) return reply.code(404).send({ error: "unknown chat surface" });
      const query = Query.safeParse(req.query ?? {});
      if (!query.success) return reply.code(400).send({ error: query.error.issues[0]?.message ?? "invalid query" });
      const ref: ChatRef = { surface: surface.data, id: req.params.id };
      try {
        return await engine.view(ref, query.data);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        const status = err instanceof ChatError ? err.status : /not found|unknown/i.test(message) ? 404 : 400;
        return reply.code(status).send({ error: message });
      }
    },
  );
}
