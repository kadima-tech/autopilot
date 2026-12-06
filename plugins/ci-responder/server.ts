import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import type { PluginStorage } from "@autopilot/plugin-api";
import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import {
  CI_AGENT,
  CI_CAPABILITY,
  CI_PLUGIN_ID,
  ENGINEERING_AGENT,
  ciPollIntervalMs,
  CiResponder,
  acceptHook,
  attachFailingLogs,
  attributionFrom,
  branchFailureFor,
  branchPorts,
  ciDispatch,
  engineerThroughWorkflow,
  ensureEngineeringHandler,
  findMergeCulprit,
  pollLinkedDefaultBranches,
  publishCiStatus,
  readDefaultBranch,
  respondToBranchFailure,
  signalFromStatusPayload,
  watchedRepositories,
  type CiTarget,
  type HookNotice,
} from "../../apps/plugin-host/src/domain/ci-responder";
import type { Db } from "../../apps/plugin-host/src/db";
import type { WorkflowDelivery } from "@autopilot/contracts";
import { listPlugins } from "../../apps/plugin-host/src/domain/workspace";
import { setBranchCiFailedListener } from "../../apps/plugin-host/src/domain/ci-observation";

let timer: ReturnType<typeof setInterval> | null = null;

function stopTimer(): void {
  if (timer) clearInterval(timer);
  timer = null;
}

/**
 * `direct` when the status arrived at Engineering: it opens the fix itself,
 * like any ticket it starts. A CI fix node saved before that still hands the
 * fix on along its own `ticket.ready` link.
 */
function responder(db: Db, storage: PluginStorage, log: (message: string) => void, direct: boolean): CiResponder {
  const dispatch = ciDispatch(db);
  return new CiResponder({
    targets: () => watchedRepositories(db),
    read: (target) => readDefaultBranch(db, target.repositoryId),
    logs: (target, runs) => attachFailingLogs(db, target.repositoryId, runs),
    workstream: (id) => dispatch?.workstream(id) ?? Promise.resolve(null),
    culprit: (target, sha) => findMergeCulprit(db, target.repositoryId, sha),
    open: (work) =>
      direct
        ? dispatch?.open(work) ?? Promise.resolve({ taskId: null, workstreamId: null, state: "refused" as const, message: "Engineering dispatch is not available." })
        : engineerThroughWorkflow(db, work.projectId, work.nodeId ?? null, work),
    record: (work) => dispatch?.record(work) ?? Promise.resolve({ taskId: null }),
    close: async (work) => {
      await dispatch?.close(work);
    },
    storage,
    log,
  });
}

/** One delivered `ci.status_changed`: decide, then open (or hand on) one fix. */
export async function onCiStatus(
  db: Db,
  storage: PluginStorage,
  log: (message: string) => void,
  projectId: string,
  payload: Record<string, unknown>,
  delivery: WorkflowDelivery | undefined,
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
    nodeId: delivery?.to.id,
    attribution: attributionFrom(delivery?.from?.config, delivery?.config),
  };
  const direct = delivery?.agent === ENGINEERING_AGENT;
  await responder(db, storage, log, direct).receive(target, signalFromStatusPayload(payload));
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

async function pluginEnabled(db: Db): Promise<boolean> {
  const plugins = await listPlugins(db);
  return plugins.some((plugin) => plugin.manifest.id === CI_PLUGIN_ID && plugin.enabled);
}

async function poll(db: Db, storage: PluginStorage): Promise<void> {
  const enabled = await pluginEnabled(db);
  await pollLinkedDefaultBranches({
    enabled,
    targets: enabled ? await watchedRepositories(db) : [],
    read: (target) => readDefaultBranch(db, target.repositoryId),
    publish: async (target, signal) => {
      await publishCiStatus(db, target, signal);
    },
    readings: storage,
  });
}

export default defineTrustedPlugin({
  setup(host) {
    stopTimer();
    ensureEngineeringHandler();
    const db = host.core.db;
    // Main branch CI → Engineering is the flow; CI fix is a node saved before it.
    for (const [agent, capability] of [
      [ENGINEERING_AGENT, "engineering"],
      [CI_AGENT, CI_CAPABILITY],
    ] as const) {
      host.workflow?.handle({
        agent,
        capability,
        event: "ci.status_changed",
        handle: ({ projectId, payload, delivery, log }) => onCiStatus(db, host.storage, log, projectId, payload, delivery),
      });
    }
    // A ticket's branch read red: only a workflow that links ci.failed out of Engineering acts on it.
    setBranchCiFailedListener(async (workstreamId) => {
      if (!(await pluginEnabled(db))) return;
      const failure = await branchFailureFor(db, workstreamId);
      if (failure) await respondToBranchFailure(branchPorts(db, host.storage, host.log), failure);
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
