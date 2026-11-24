import type { FastifyInstance, FastifyReply } from "fastify";
import {
  MemoryCandidateSchema,
  MemoryCorrectionSchema,
  MemoryQuerySchema,
  MemoryShareSchema,
} from "@autopilot/contracts";
import type { MemoryService } from "./domain/memory";

/** Invalid input reads like every other route's: the first issue's message, not zod's issue list as JSON. */
function message(err: unknown): string {
  if (err && typeof err === "object" && (err as { name?: string }).name === "ZodError") {
    return (err as { issues: Array<{ message?: string }> }).issues[0]?.message ?? "Invalid input";
  }
  return err instanceof Error ? err.message : String(err);
}

function statusFor(err: unknown): number {
  const text = message(err);
  if (/not found/i.test(text)) return 404;
  if (/invalid or expired|token/i.test(text)) return 401;
  return 400;
}

/**
 * The reads and `POST …/memories/:id/share` are served by the Rust server
 * (apps/server/src/routes/memory.rs); these handlers are the reference it is
 * held to until the TypeScript API goes, and change with it (tests/parity.rs
 * compares them). Corrections, index rebuilds and the agent tool endpoints
 * are still served here.
 */
export function registerMemoryRoutes(app: FastifyInstance, memory: MemoryService) {
  const respond = async (reply: FastifyReply, fn: () => Promise<unknown>) => {
    try {
      return await fn();
    } catch (err) {
      return reply.code(statusFor(err)).send({ ok: false, error: message(err) });
    }
  };

  app.get<{ Params: { projectId: string } }>("/api/projects/:projectId/memories", (req, reply) =>
    respond(reply, async () => {
      const query = MemoryQuerySchema.parse(req.query ?? {});
      return { ok: true, ...(await memory.search(req.params.projectId, query)) };
    }),
  );

  app.get<{ Params: { projectId: string } }>("/api/projects/:projectId/memories/status", (req, reply) =>
    respond(reply, async () => ({ ok: true, index: await memory.indexState(req.params.projectId) })),
  );

  app.post<{ Params: { projectId: string } }>("/api/projects/:projectId/memories/rebuild-index", (req, reply) =>
    respond(reply, async () => ({ ok: true, index: await memory.startRebuild(req.params.projectId) })),
  );

  app.get<{ Params: { projectId: string } }>("/api/projects/:projectId/memories/worker-contexts", (req, reply) =>
    respond(reply, async () => ({
      ok: true,
      contexts: await memory.listWorkerContexts(req.params.projectId, 8),
    })),
  );

  app.get<{ Params: { projectId: string }; Querystring: { status?: string } }>(
    "/api/projects/:projectId/memories/candidates",
    (req, reply) =>
      respond(reply, async () => ({
        ok: true,
        candidates: await memory.listCandidates(req.params.projectId, req.query.status ?? "pending"),
      })),
  );

  app.get<{ Params: { projectId: string; id: string } }>("/api/projects/:projectId/memories/:id", (req, reply) =>
    respond(reply, async () => ({ ok: true, memory: await memory.get(req.params.projectId, req.params.id) })),
  );

  app.patch<{ Params: { projectId: string; id: string } }>("/api/projects/:projectId/memories/:id", (req, reply) =>
    respond(reply, async () => {
      const input = MemoryCorrectionSchema.parse(req.body ?? {});
      return { ok: true, memory: await memory.correct(req.params.projectId, req.params.id, input) };
    }),
  );

  app.post<{ Params: { projectId: string; id: string } }>("/api/projects/:projectId/memories/:id/share", (req, reply) =>
    respond(reply, async () => {
      const input = MemoryShareSchema.parse(req.body ?? {});
      return { ok: true, memory: await memory.share(req.params.projectId, req.params.id, input.projectId) };
    }),
  );

  app.get<{ Params: { id: string } }>("/api/workstreams/:id/memory-context", (req, reply) =>
    respond(reply, async () => ({
      ok: true,
      context: await memory.workerContextForWorkstream(req.params.id),
    })),
  );

  /** A worker's candidate learning: a proposal only, never a durable memory. */
  app.post("/api/agent/tools/memory-candidate", (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const authorization = String(req.headers.authorization ?? "");
    const token = authorization.startsWith("Bearer ") ? authorization.slice(7).trim() : String(body.token ?? "").trim();
    return respond(reply, async () => {
      const input = MemoryCandidateSchema.parse(body);
      const result = await memory.proposeCandidate(token, input);
      return {
        ok: true,
        result: {
          candidateId: result.candidate.id,
          status: result.candidate.status,
          duplicate: result.duplicate,
          message: "Candidate learning recorded for the PM to assess. No memory was written.",
        },
      };
    });
  });
  app.post("/api/agent/tools/memory", (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const authorization = String(req.headers.authorization ?? "");
    const token = authorization.startsWith("Bearer ") ? authorization.slice(7).trim() : String(body.token ?? "").trim();
    return respond(reply, async () => {
      const input = MemoryCandidateSchema.parse(body);
      const result = await memory.proposeCandidate(token, input);
      return {
        ok: true,
        result: {
          candidateId: result.candidate.id,
          status: result.candidate.status,
          duplicate: result.duplicate,
          message: "Candidate learning recorded for the PM to assess. No memory was written.",
        },
      };
    });
  });
}
