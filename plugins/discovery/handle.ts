/**
 * What a discovery container does with `ticket.ready`.
 *
 * It records one outcome on the ticket (the board already reads that record)
 * and emits the next event from the node's own id:
 *
 * - `ready` emits `ticket.ready` toward whatever the project linked (engineering)
 * - `split`, `blocked` and `needs_human` emit `work.state_changed`
 *
 * The handler does not start a worker and does not create the child tickets.
 */

import { recordedReproduction, type DiscoveryStatus, type ProjectTaskDiscovery } from "@autopilot/contracts/discovery";
import { nodeAgentRef, projectWorkflow } from "@autopilot/contracts";
import type { Db } from "../../apps/api/src/db";
import { deliverWorkflowEvent, workflowContainers, type WorkflowPublishResult } from "../../apps/api/src/domain/workflow-dispatch";
import { DISCOVERY_AGENT, assessDiscovery, type DiscoveryOutcome, type DiscoveryVerdict } from "./assess";
import { observeInput, observePackage } from "./observe";

export interface DiscoveryJudgement {
  verdict: DiscoveryVerdict;
  headline: string;
  repoId: string | null;
  /** Set when this invocation was an echo of an event discovery itself emitted. */
  passthrough?: boolean;
  delivery: WorkflowPublishResult;
}

const STATUS: Record<DiscoveryVerdict, DiscoveryStatus> = {
  ready: "proceed",
  split: "split_proposed",
  blocked: "blocked",
  needs_human: "needs_human",
};

async function sourceNodeId(db: Db, projectId: string): Promise<string | null> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  const view = projectWorkflow(row?.configuration);
  const containers = await workflowContainers(db);
  return view.workflow.nodes.find((node) => nodeAgentRef(node, containers) === DISCOVERY_AGENT)?.id ?? null;
}

function stored(outcome: DiscoveryOutcome, bug: boolean): Omit<ProjectTaskDiscovery, "label" | "open"> {
  const status = STATUS[outcome.verdict];
  const blocked = outcome.verdict === "blocked";
  const missing = blocked ? outcome.blockers.map((item) => item.unblock ?? item.summary).join(" ") : null;
  return {
    status,
    inspected: outcome.brief?.inspected ?? [],
    couldNotInspect: outcome.reasons.filter((item) => item.code === "could_not_inspect" || item.code === "repo_unreadable" || item.code === "repo_not_read").map((item) => item.summary),
    risks: outcome.brief?.risks ?? outcome.blockers.map((item) => item.summary),
    summary: outcome.headline,
    recommendation: outcome.verdict === "ready" ? "proceed" : outcome.verdict === "split" ? "split" : null,
    missingAccess: missing ? missing.slice(0, 1000) : null,
    asked: [],
    unrequestable: outcome.verdict === "needs_human" ? outcome.headline.slice(0, 1000) : null,
    packages: (outcome.children ?? []).map((child) => ({
      title: child.title,
      risk: child.risk,
      ...(child.repoId ? { repoId: child.repoId } : {}),
      ...(child.repoName ? { repoName: child.repoName } : {}),
    })),
    bug,
    reproduction: outcome.brief?.reproduction
      ? recordedReproduction({
          how: outcome.brief.reproduction.how,
          command: outcome.brief.reproduction.command,
          observed: outcome.brief.reproduction.observed,
          ...(outcome.brief.reproduction.target ? { target: outcome.brief.reproduction.target } : {}),
        })
      : null,
    decision: null,
    workstreamId: null,
    updatedAt: new Date().toISOString(),
  };
}

async function save(db: Db, taskId: string, outcome: DiscoveryOutcome, bug: boolean): Promise<void> {
  const record = stored(outcome, bug);
  await db.rows(`update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1`, [taskId, JSON.stringify(record)]);
}

function judgement(outcome: DiscoveryOutcome, repoId: string | null, delivery: WorkflowPublishResult): DiscoveryJudgement {
  return { verdict: outcome.verdict, headline: outcome.headline, repoId, delivery };
}

/**
 * Judge the package `ticket.ready` names and emit the next event.
 * An event this container already emitted is not judged again.
 */
export async function handleTicketReady(db: Db, projectId: string, payload: Record<string, unknown>): Promise<DiscoveryJudgement> {
  if (payload.fromDiscovery === true) {
    return {
      verdict: "ready",
      headline: "Discovery already judged this package.",
      repoId: typeof payload.repoId === "string" ? payload.repoId : null,
      passthrough: true,
      delivery: { legacy: false, deliveries: [], results: [] },
    };
  }
  const taskId = typeof payload.taskId === "string" ? payload.taskId.trim() : "";
  const nodeId = await sourceNodeId(db, projectId);
  const emit = (type: "ticket.ready" | "work.state_changed", body: Record<string, unknown>) =>
    deliverWorkflowEvent(db, { projectId, type, sourceNodeId: nodeId, payload: { ...body, taskId, fromDiscovery: true } });

  if (!taskId) {
    const delivery = await emit("work.state_changed", { verdict: "needs_human", headline: "ticket.ready did not name a package." });
    return { verdict: "needs_human", headline: "ticket.ready did not name a package.", repoId: null, delivery };
  }

  const observed = await observePackage(db, projectId, taskId, observeInput(payload));
  if (typeof observed === "string") {
    const delivery = await emit("work.state_changed", { verdict: "needs_human", headline: observed });
    return { verdict: "needs_human", headline: observed, repoId: null, delivery };
  }
  const assessed = assessDiscovery(observed);
  if (!assessed.ok) {
    const delivery = await emit("work.state_changed", { verdict: "needs_human", headline: assessed.error });
    return { verdict: "needs_human", headline: assessed.error, repoId: null, delivery };
  }
  const outcome = assessed.outcome;
  await save(db, taskId, outcome, observed.package.bug);
  if (outcome.verdict === "ready" && outcome.brief) {
    const delivery = await emit("ticket.ready", {
      verdict: "ready",
      repoId: outcome.brief.repoId,
      actorId: payload.actorId ?? null,
      trigger: payload.trigger ?? null,
      objective: payload.objective ?? null,
      brief: outcome.brief,
    });
    return judgement(outcome, outcome.brief.repoId, delivery);
  }
  const delivery = await emit("work.state_changed", {
    verdict: outcome.verdict,
    headline: outcome.headline,
    reasons: outcome.reasons,
    blockers: outcome.blockers,
    questions: outcome.questions,
    children: outcome.children,
    withheldSplit: outcome.withheldSplit,
  });
  return judgement(outcome, null, delivery);
}
