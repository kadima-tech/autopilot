import type { FastifyInstance } from "fastify";
import { BugReportInputError, fileBugReport, type BugReportDeps } from "./domain/bug-report";
import { isGithubAuthError, redactGithubSecrets } from "./domain/github";

export function registerBugReportRoutes(app: FastifyInstance, deps: BugReportDeps) {
  app.post("/api/bug-reports", async (req, reply) => {
    try {
      return await fileBugReport(req.body, deps);
    } catch (err) {
      if (err instanceof BugReportInputError) return reply.code(400).send({ ok: false, error: err.message });
      const repository = deps.repository ?? "the bug report repository";
      const message = isGithubAuthError(err)
        ? `GitHub rejected the API's credential for ${repository}. Check that GITHUB_TOKEN (or \`gh auth\`) can create issues there.`
        : redactGithubSecrets(err instanceof Error ? err.message : String(err));
      return reply.code(502).send({ ok: false, error: message });
    }
  });
}
