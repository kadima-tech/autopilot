import { projectWorkflow } from "@autopilot/contracts";
import { deliverWorkflowEvent } from "../../apps/api/src/domain/workflow-dispatch";
import { defineTrustedPlugin } from "../../apps/api/src/plugins/trusted";
import { REVIEW_AGENT, REVIEW_CAPABILITY, REVIEW_SUBSCRIBES, reviewWorkflowEvent } from "./events";

/**
 * The review node container. A project opts in by listing `autopilot.review/agent`.
 * Nothing here adds that node to a workflow.
 */
export default defineTrustedPlugin({
  setup(host) {
    const storage = host.storage;
    const db = host.core.db;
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
            emit: (published) =>
              deliverWorkflowEvent(db, {
                projectId: ctx.projectId,
                type: published.type,
                sourceNodeId: published.sourceNodeId,
                payload: published.payload,
              }),
          });
        },
      });
    }
  },
});

async function reviewNodeId(db: Parameters<typeof deliverWorkflowEvent>[0], projectId: string): Promise<string | undefined> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  return projectWorkflow(row?.configuration).workflow.nodes.find((node) => node.agent === REVIEW_AGENT)?.id;
}
