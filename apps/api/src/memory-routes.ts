import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { MemoryCandidateSchema } from "@autopilot/contracts";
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
 * The agent tool endpoints for memory. Every other memory route (reads,
 * sharing, corrections, index rebuilds) is the Rust server's
 * (apps/server/src/routes/memory.rs).
 */
export function registerMemoryRoutes(app: FastifyInstance, memory: MemoryService) {
  /** A worker's candidate learning: a proposal only, never a durable memory. */
  const proposeCandidate = async (req: FastifyRequest, reply: FastifyReply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const authorization = String(req.headers.authorization ?? "");
    const token = authorization.startsWith("Bearer ") ? authorization.slice(7).trim() : String(body.token ?? "").trim();
    try {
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
    } catch (err) {
      return reply.code(statusFor(err)).send({ ok: false, error: message(err) });
    }
  };
  app.post("/api/agent/tools/memory-candidate", proposeCandidate);
  app.post("/api/agent/tools/memory", proposeCandidate);
}
