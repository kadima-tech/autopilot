import type { FastifyInstance } from "fastify";
import type { VoiceService } from "./domain/voice";
import { ChatError } from "./domain/chat/engine";
import { sendDeliveryFailure } from "./supervisor-routes";

/**
 * Voice mode. The message and stop routes take the operator like every other
 * `/api` route; the tool route is public and authorised by a running voice
 * turn's token alone. Only text crosses this boundary, never audio.
 */
export function registerVoiceRoutes(app: FastifyInstance, voice: VoiceService) {
  app.post("/api/voice/stop", () => voice.stop());
  app.get<{ Querystring: { limit?: string } }>("/api/voice/turns", (req) => voice.turns(req.query.limit));
  app.post("/api/voice/messages", async (req, reply) => {
    try {
      return await voice.message(req.body);
    } catch (error) {
      return sendDeliveryFailure(reply, error);
    }
  });
  app.post<{ Params: { key: string } }>("/api/voice/tools/:key", async (req, reply) => {
    const auth = String(req.headers.authorization ?? "");
    try {
      return await voice.tool(auth.startsWith("Bearer ") ? auth.slice(7).trim() : "", req.params.key, req.body);
    } catch (err) {
      const error = err instanceof Error ? err.message : String(err);
      return reply.code(err instanceof ChatError ? err.status : /token/i.test(error) ? 401 : 400).send({ ok: false, error });
    }
  });
}
