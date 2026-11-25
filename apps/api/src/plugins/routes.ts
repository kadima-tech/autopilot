import type { FastifyInstance } from "fastify";
import type { Db } from "../db";
import type { CommandService } from "../domain/commands";
import type { PlanningService } from "../domain/planning";
import { PLUGIN_TOOL_PATH, checkToolAccess, pluginTool } from "../domain/tools";
import { loadWorkspace } from "../domain/workspace";
import type { PluginRuntime } from "./runtime";

/**
 * The plugin-facing routes: the workspace configuration with each plugin's
 * server status, and the one endpoint every plugin tool is called through.
 */
export function registerPluginRoutes(
  app: FastifyInstance,
  deps: { db: Db; runtime: PluginRuntime; commands: CommandService; planning: PlanningService },
): void {
  const { db, runtime, commands, planning } = deps;

  app.get("/api/workspace", async () => ({ ...(await loadWorkspace(db)), plugins: await runtime.plugins() }));

  /*
   * A plugin tool call from a run. The route is public like the other agent
   * tool routes: the bearer token is the run's or turn's own, minted for its
   * lease, and a call is allowed only while that lease holds a live grant
   * for this tool.
   */
  app.post<{ Params: { key: string }; Body: { input?: unknown; token?: unknown } | undefined }>(
    `${PLUGIN_TOOL_PATH}/:key`,
    async (req, reply) => {
      const key = String(req.params.key);
      const header = String(req.headers.authorization ?? "");
      const token = header.startsWith("Bearer ")
        ? header.slice("Bearer ".length).trim()
        : typeof req.body?.token === "string"
          ? req.body.token.trim()
          : "";
      if (!token) return reply.code(401).send({ ok: false, error: "Missing run token" });
      if (!pluginTool(key)) return reply.code(404).send({ ok: false, error: `There is no tool "${key}" on this control plane` });

      const caller = (await commands.runToolCaller(token)) ?? (await planning.turnToolCaller(token));
      if (!caller) return reply.code(401).send({ ok: false, error: "This run token is invalid or expired" });
      const access = await checkToolAccess(db, {
        leaseId: caller.leaseId,
        projectId: caller.projectId,
        role: caller.role,
        toolKey: key,
      });
      if (!access.ok) return reply.code(403).send({ ok: false, error: access.error ?? "This tool is not available." });

      try {
        const result = await runtime.callTool(key, req.body?.input ?? {}, {
          projectId: caller.projectId,
          role: caller.role,
          workstreamId: caller.workstreamId,
          conversationId: "conversationId" in caller ? caller.conversationId : null,
        });
        return { ok: true, result };
      } catch (error) {
        return reply.code(502).send({ ok: false, error: error instanceof Error ? error.message : String(error) });
      }
    },
  );
}
