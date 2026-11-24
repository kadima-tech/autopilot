import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import type { PluginStorage } from "@autopilot/plugin-api";
import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import {
  CI_AGENT,
  CI_CAPABILITY,
  CI_PLUGIN_ID,
  ciPollIntervalMs,
  CiResponder,
  acceptHook,
  attachFailingLogs,
  ciDispatch,
  engineerThroughWorkflow,
  ensureEngineeringHandler,
  publishCiStatus,
  readDefaultBranch,
  signalFromStatusPayload,
  watchedRepositories,
  type CiTarget,
  type HookNotice,
} from "../../apps/api/src/domain/ci-responder";
import type { Db } from "../../apps/api/src/db";
import { listPlugins } from "../../apps/api/src/domain/workspace";

let timer: ReturnType<typeof setInterval> | null = null;

function stopTimer(): void {
  if (timer) clearInterval(timer);
  timer = null;
}

function responder(db: Db, storage: PluginStorage, log: (message: string) => void): CiResponder {
  const dispatch = ciDispatch(db);
  return new CiResponder({
    targets: () => watchedRepositories(db),
    read: (target) => readDefaultBranch(db, target.repositoryId),
    logs: (target, runs) => attachFailingLogs(db, target.repositoryId, runs),
    workstream: (id) => dispatch?.workstream(id) ?? Promise.resolve(null),
    open: (work) => engineerThroughWorkflow(db, work.projectId, work.nodeId ?? null, work),
    record: (work) => dispatch?.record(work) ?? Promise.resolve({ taskId: null }),
    close: async (work) => {
      await dispatch?.close(work);
    },
    storage,
    log,
  });
}

/** One delivered `ci.status_changed`: decide, then ask engineering through `ticket.ready`. */
export async function onCiStatus(
  db: Db,
  storage: PluginStorage,
  log: (message: string) => void,
  projectId: string,
  payload: Record<string, unknown>,
  nodeId: string | undefined,
): Promise<void> {
  const repositoryId = typeof payload.repositoryId === "string" ? payload.repositoryId : "";
  if (!repositoryId) return;
  const target: CiTarget = {
    key: `${projectId}:${repositoryId}`,
    projectId,
    repositoryId,
    repositoryName: typeof payload.repositoryName === "string" ? payload.repositoryName : repositoryId,
    slug: typeof payload.slug === "string" ? payload.slug : null,
    branch: typeof payload.branch === "string" ? payload.branch : "main",
    nodeId,
  };
  await responder(db, storage, log).receive(target, signalFromStatusPayload(payload));
}

async function publishHook(db: Db, notice: HookNotice): Promise<void> {
  if (notice.kind === "ignore") return;
  const targets = (await watchedRepositories(db)).filter(
    (target) => target.slug?.toLowerCase() === notice.slug.toLowerCase() && target.branch === notice.branch,
  );
  for (const target of targets) {
    if (notice.kind === "failure") {
      await publishCiStatus(db, target, { status: "failed", sha: notice.sha, runs: [notice.run] });
      continue;
    }
    const read = await readDefaultBranch(db, target.repositoryId);
    if (read) await publishCiStatus(db, target, read);
  }
}

async function poll(db: Db, storage: PluginStorage): Promise<void> {
  const plugins = await listPlugins(db);
  if (!plugins.some((plugin) => plugin.manifest.id === CI_PLUGIN_ID && plugin.enabled)) return;
  for (const target of await watchedRepositories(db)) {
    const signal = await readDefaultBranch(db, target.repositoryId);
    if (!signal) continue;
    const previous = (await storage.get("readings", target.key)) as { status?: string; sha?: string } | null;
    if (previous && previous.status === signal.status && previous.sha === signal.sha) continue;
    await storage.put("readings", target.key, { status: signal.status, sha: signal.sha });
    await publishCiStatus(db, target, signal);
  }
}

export default defineTrustedPlugin({
  setup(host) {
    stopTimer();
    ensureEngineeringHandler();
    const db = host.core.db;
    host.workflow?.handle({
      agent: CI_AGENT,
      capability: CI_CAPABILITY,
      event: "ci.status_changed",
      handle: ({ projectId, payload, delivery, log }) =>
        onCiStatus(db, host.storage, log, projectId, payload, delivery?.to.id),
    });
    const interval = ciPollIntervalMs();
    if (interval > 0) {
      timer = setInterval(
        () => void poll(db, host.storage).catch((err) => host.log(err instanceof Error ? err.message : String(err))),
        interval,
      );
      timer.unref?.();
    }
  },
  routes(app: FastifyInstance, core) {
    app.addContentTypeParser("application/json", { parseAs: "buffer" }, (_request, body, done) => {
      done(null, body);
    });
    app.post("/api/hooks/ci", async (request: FastifyRequest, reply: FastifyReply) => {
      const body = Buffer.isBuffer(request.body) ? request.body : Buffer.from("");
      const secret = process.env.CI_RESPONDER_WEBHOOK_SECRET?.trim() || null;
      const result = await acceptHook({
        secret,
        headers: request.headers as Record<string, unknown>,
        body,
        onNotice: (notice) => publishHook(core.db, notice),
      });
      if (result.status === 204) return reply.code(204).send();
      return reply.code(result.status).send({ ok: false, error: result.error });
    });
  },
});
