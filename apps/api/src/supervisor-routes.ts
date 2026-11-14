import type { FastifyInstance } from "fastify";
import { SUPERVISOR_ID, SupervisorMessage } from "@autopilot/contracts";
import type { SupervisorService } from "./domain/supervisor";
import { ChatError, type ChatEngine } from "./domain/chat/engine";

/** Operator authentication is mandatory whenever the control plane is remote. */
export function registerSupervisorRoutes(app: FastifyInstance, supervisor: SupervisorService, engine: ChatEngine) {
  app.get("/api/supervisor", () => supervisor.overview());
  app.post("/api/supervisor/stop", () => engine.stop({surface:"supervisor",id:SUPERVISOR_ID}));
  app.post("/api/supervisor/messages", async (req, reply) => {
    const parsed = SupervisorMessage.safeParse(req.body);
    if (!parsed.success) return reply.code(400).send({ error: parsed.error.issues[0]?.message });
    const { text, requestKey, projectId, sourceSeq } = parsed.data;
    try {
      return await engine.send({ surface: "supervisor", id: SUPERVISOR_ID }, {
        text, requestKey, ...(projectId ? { supervisorTarget: { projectId, sourceSeq } } : {}),
      });
    } catch (error) {
      return reply.code(error instanceof ChatError ? error.status : 400).send({ error: error instanceof Error ? error.message : String(error) });
    }
  });
}
