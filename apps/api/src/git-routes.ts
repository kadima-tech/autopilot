import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import type { GitHttpBackend } from "./domain/git-http";

/**
 * `/api/git/<repoId>.git/...` for `git` transport workers. The route is public
 * to the operator-token check (see `isPublicRoute`); every request is
 * authorised by its lease token in `GitHttpBackend` instead.
 */
export function registerGitRoutes(app: FastifyInstance, backend: GitHttpBackend): void {
  void app.register(async (scope) => {
    // Pack data streams straight into git; never buffer or parse it.
    scope.removeAllContentTypeParsers();
    scope.addContentTypeParser("*", (_req, _payload, done) => done(null));

    const handler = async (req: FastifyRequest<{ Params: { repo: string; "*": string } }>, reply: FastifyReply) => {
      const query = req.raw.url?.split("?")[1] ?? "";
      reply.hijack();
      const served = await backend.handle(req.raw, reply.raw, req.params.repo, req.params["*"] ?? "", query).catch((err: unknown) => {
        if (!reply.raw.headersSent) {
          reply.raw.writeHead(500, { "Content-Type": "text/plain" });
          reply.raw.end(`${err instanceof Error ? err.message : String(err)}\n`);
        }
        return true;
      });
      if (!served) {
        reply.raw.writeHead(404, { "Content-Type": "text/plain" });
        reply.raw.end("Not a git smart-HTTP path.\n");
      }
    };
    scope.get("/api/git/:repo/*", handler);
    scope.post("/api/git/:repo/*", handler);
  });
}
