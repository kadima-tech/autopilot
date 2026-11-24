import { projectHarnessPolicy, projectWorkflow } from "@autopilot/contracts";
import { parseRepoSlug } from "../../apps/api/src/domain/providers/types";
import { providerForRemote } from "../../apps/api/src/domain/providers/index";
import { deliverWorkflowEvent } from "../../apps/api/src/domain/workflow-dispatch";
import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import type { ChangeForge, ChangeRef } from "./act";
import { REVIEW_AGENT, REVIEW_CAPABILITY, REVIEW_SUBSCRIBES, completeReviewTurn, rememberReviewTurn, reviewWorkflowEvent } from "./events";

/**
 * The review node container. A project opts in by listing `autopilot.review/agent`.
 * Nothing here adds that node to a workflow.
 */
export default defineTrustedPlugin({
  setup(host) {
    const storage = host.storage;
    const db = host.core.db;
    const forge = projectForge(db);
    const emit = (projectId: string, published: { type: string; sourceNodeId?: string; payload: Record<string, unknown> }) =>
      deliverWorkflowEvent(db, {
        projectId,
        type: published.type,
        sourceNodeId: published.sourceNodeId,
        payload: published.payload,
      });
    host.turns?.handle({
      agent: REVIEW_AGENT,
      onResult: (result) => completeReviewTurn({ result, storage, forge, emit: (published) => emit(result.projectId, published) }),
    });
    for (const event of REVIEW_SUBSCRIBES) {
      host.workflow?.handle({
        agent: REVIEW_AGENT,
        capability: REVIEW_CAPABILITY,
        event,
        handle: async (ctx) => {
          const sourceNodeId = await reviewNodeId(db, ctx.projectId);
          return reviewWorkflowEvent({
            event,
            projectId: ctx.projectId,
            payload: ctx.payload,
            storage,
            ...(sourceNodeId ? { sourceNodeId } : {}),
            log: ctx.log,
            forge,
            enqueue: async (turn) => {
              if (!host.turns) throw new Error("This host cannot queue a review turn.");
              const harness = await reviewAdapter(db, ctx.projectId);
              const queued = await host.turns.enqueue({
                agent: REVIEW_AGENT,
                projectId: ctx.projectId,
                workstreamId: turn.workstreamId,
                adapter: harness.adapter,
                ...(harness.model ? { model: harness.model } : {}),
                ...(harness.profileId ? { profileId: harness.profileId } : {}),
                title: turn.title,
                objective: turn.objective,
                instructions: turn.instructions,
              });
              await rememberReviewTurn(storage, ctx.projectId, queued.id, {
                packageId: turn.packageId,
                payload: ctx.payload,
                ...(sourceNodeId ? { sourceNodeId } : {}),
              });
            },
            emit: (published) => emit(ctx.projectId, published),
          });
        },
      });
    }
  },
});

async function reviewAdapter(
  db: Parameters<typeof deliverWorkflowEvent>[0],
  projectId: string,
): Promise<{ adapter: string; model?: string; profileId?: string }> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  const policy = projectHarnessPolicy(row?.configuration);
  const allowed = (id: string) => policy.allowedHarnesses === null || policy.allowedHarnesses.includes(id);
  const chosen = policy.defaultHarness && allowed(policy.defaultHarness)
    ? policy.defaultHarness
    : policy.allowedHarnesses?.find((id) => id && id !== "scripted") ?? policy.allowedHarnesses?.[0] ?? "scripted";
  const model = policy.harnessModels[chosen] ?? (chosen === "scripted" ? "scripted/deterministic" : undefined);
  const profileId = policy.harnessAccounts[chosen];
  return { adapter: chosen, ...(model ? { model } : {}), ...(profileId ? { profileId } : {}) };
}

function projectForge(db: Parameters<typeof deliverWorkflowEvent>[0]): ChangeForge {
  return {
    async read({ projectId, payload }) {
      const number = numberOf(payload.number ?? payload.pullRequest);
      const remoteUrl = text(payload.remoteUrl) ?? (await projectRemote(db, projectId));
      if (!remoteUrl || number == null) throw new Error("The review needs the pull request number and repository.");
      const provider = await providerForRemote(remoteUrl);
      const base = text(payload.base) ?? "main";
      const head = text(payload.head) ?? "";
      const diff = provider.changeRequestDiff
        ? await provider.changeRequestDiff(remoteUrl, number)
        : await provider.compare(remoteUrl, base, head);
      const change: ChangeRef = {
        slug: parseRepoSlug(remoteUrl) ?? remoteUrl,
        remoteUrl,
        number,
        sha: text(payload.sha),
      };
      return { diff: diff.patch, change };
    },
    async comment(change, body) {
      const provider = await providerForRemote(change.remoteUrl);
      if (!provider.commentOnChangeRequest) throw new Error(`${provider.label} cannot comment on a change request.`);
      await provider.commentOnChangeRequest({ repo: { slug: change.slug, remoteUrl: change.remoteUrl }, number: change.number, body });
    },
    async merge(change) {
      const provider = await providerForRemote(change.remoteUrl);
      const merged = await provider.mergeChangeRequest({
        repo: { slug: change.slug, remoteUrl: change.remoteUrl },
        number: change.number,
        sha: change.sha,
      });
      if (!merged.merged) throw new Error(merged.message || `${provider.label} did not merge the change request.`);
      return { sha: merged.sha, message: merged.message };
    },
  };
}

async function projectRemote(db: Parameters<typeof deliverWorkflowEvent>[0], projectId: string): Promise<string | null> {
  const row = await db.one<{ remote_url: string | null }>(
    `select remote_url from repos where project_id = $1 order by sort_order, id limit 1`,
    [projectId],
  );
  return row?.remote_url ?? null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function numberOf(value: unknown): number | null {
  const number = typeof value === "number" ? value : typeof value === "string" ? Number(value) : NaN;
  return Number.isInteger(number) && number > 0 ? number : null;
}

async function reviewNodeId(db: Parameters<typeof deliverWorkflowEvent>[0], projectId: string): Promise<string | undefined> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  return projectWorkflow(row?.configuration).workflow.nodes.find((node) => node.agent === REVIEW_AGENT)?.id;
}
