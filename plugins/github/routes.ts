import type { FastifyInstance, FastifyRequest } from "fastify";
import type { Db } from "../../apps/api/src/db";
import type { EventStore } from "../../apps/api/src/domain/store";
import { GithubOAuthService, parseGithubOAuthSettings } from "./github-oauth";

/** The GitHub connection's own routes: OAuth device flow and the repository picker. */
export function registerGithubRoutes(app: FastifyInstance, db: Db, store: EventStore): void {
  const githubOAuth = new GithubOAuthService(db);

  /**
   * Whether this server can start GitHub's device flow.
   *
   * An unconnected project has no integration row to carry the flag, so the
   * integrations panel asks here instead of guessing from the build. Only the
   * boolean and default scope are public; the client id stays on the server.
   *
   * `account` is the install's already-authorized GitHub account (login and
   * scopes, never the token): a project without a connection can then go
   * straight to the repository picker instead of authorizing again.
   */
  app.get("/api/integrations/github/oauth/status", async () => {
    const account = await githubOAuth.account().catch(() => null);
    try {
      const settings = parseGithubOAuthSettings();
      return { available: true, scope: settings.scope, account };
    } catch {
      return { available: false, scope: null, account };
    }
  });

  /**
   * Repositories the connected GitHub account can link.
   *
   * The picker reads this instead of asking the user for an `owner/name`
   * string; search is applied before the response so the browser only receives
   * the matching repositories.
   */
  app.get(
    "/api/projects/:id/integrations/github/repositories",
    async (
      req: FastifyRequest<{
        Params: { id: string };
        Querystring: { integrationId?: string; query?: string };
      }>,
      reply,
    ) => {
      try {
        return await githubOAuth.listRepositories(req.params.id, {
          ...(req.query.integrationId ? { integrationId: String(req.query.integrationId) } : {}),
          ...(req.query.query ? { query: String(req.query.query) } : {}),
        });
      } catch (err) {
        return reply
          .code(400)
          .send({ ok: false, error: err instanceof Error ? err.message : String(err) });
      }
    },
  );

  /**
   * Start GitHub's OAuth device flow for one project connection.
   *
   * The browser receives only the short user code and the verification URL; the
   * device code and the eventual access token stay on the server. The flow is
   * bound to this project (and integration, when one already exists); the
   * approved token becomes the install's GitHub account, shared by every
   * project that has no token of its own.
   */
  app.post(
    "/api/projects/:id/integrations/github/oauth/start",
    async (
      req: FastifyRequest<{
        Params: { id: string };
        Body: { integrationId?: string; config?: Record<string, unknown> };
      }>,
      reply,
    ) => {
      try {
        return await githubOAuth.start({
          projectId: req.params.id,
          ...(req.body?.integrationId ? { integrationId: String(req.body.integrationId) } : {}),
          ...(req.body?.config &&
          typeof req.body.config === "object" &&
          !Array.isArray(req.body.config)
            ? { config: req.body.config }
            : {}),
        });
      } catch (err) {
        return reply
          .code(400)
          .send({ ok: false, error: err instanceof Error ? err.message : String(err) });
      }
    },
  );

  /**
   * Ask GitHub whether the user has approved the code yet. Polling is driven by
   * the open integrations panel, so a closed tab leaves nothing running.
   */
  app.post(
    "/api/projects/:id/integrations/github/oauth/:flowId/poll",
    async (
      req: FastifyRequest<{ Params: { id: string; flowId: string } }>,
      reply,
    ) => {
      try {
        const result = await githubOAuth.poll(req.params.id, req.params.flowId);
        if (result.state === "complete") {
          // The project tab and the board both read the connection, so refresh
          // clients once the token has been stored.
          store.bus.emit("message", { kind: "projects" });
          store.bus.emit("message", { kind: "board" });
        }
        return result;
      } catch (err) {
        return reply
          .code(400)
          .send({ ok: false, error: err instanceof Error ? err.message : String(err) });
      }
    },
  );
}
