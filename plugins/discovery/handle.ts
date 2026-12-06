/**
 * What a discovery container does with `ticket.ready`.
 *
 * It records one outcome on the ticket (the board already reads that record)
 * and emits the next event from the node's own id:
 *
 * - `ready` emits `ticket.ready` toward whatever the project linked (engineering)
 * - `split`, `options`, `blocked` and `needs_human` emit `work.state_changed`;
 *   on `options` the ticket waits for the user's choice on its ticket page,
 *   and the choice starts engineering with the chosen approach
 *
 * The handler does not start a worker and does not create the child tickets.
 */

import { nodeAgentRef, projectWorkflow, type NodeTurnResult, type ProjectWorkflowNode } from "@autopilot/contracts";
import { recordedReproduction, userConstraints, type DiscoveryStatus, type ProjectTaskDiscovery } from "@autopilot/contracts/discovery";
import type { NodeTurnRequest } from "@autopilot/plugin-api";
import type { Db } from "../../apps/plugin-host/src/db";
import { nodeTurnHarness } from "../../apps/plugin-host/src/domain/node-harness";
import { deliverWorkflowEvent, workflowContainers, type WorkflowPublishResult } from "../../apps/plugin-host/src/domain/workflow-dispatch";
import { DISCOVERY_AGENT, DISCOVERY_INSTRUCTIONS, assessDiscovery, type DiscoveryOutcome, type DiscoverySnapshot, type DiscoveryVerdict } from "./assess";
import { observeInput, observePackage, type ObserveInput } from "./observe";

export interface DiscoveryJudgement {
  verdict: DiscoveryVerdict;
  headline: string;
  repoId: string | null;
  /** Set when this invocation was an echo of an event discovery itself emitted. */
  passthrough?: boolean;
  delivery: WorkflowPublishResult;
}

export type DiscoveryReceipt = DiscoveryJudgement | { pending: true; headline: string };

export interface DiscoveryTurns {
  enqueue(request: NodeTurnRequest): Promise<{ id: string }>;
}

const STATUS: Record<DiscoveryVerdict, DiscoveryStatus> = {
  ready: "proceed",
  split: "split_proposed",
  options: "options_proposed",
  blocked: "blocked",
  needs_human: "needs_human",
};

/** The project's discovery node: the first node whose container is discovery's. */
async function discoveryNode(db: Db, projectId: string): Promise<ProjectWorkflowNode | null> {
  const row = await db.one<{ configuration: unknown }>(`select configuration from projects where id = $1`, [projectId]);
  const view = projectWorkflow(row?.configuration);
  const containers = await workflowContainers(db);
  return view.workflow.nodes.find((node) => nodeAgentRef(node, containers) === DISCOVERY_AGENT) ?? null;
}

async function sourceNodeId(db: Db, projectId: string): Promise<string | null> {
  return (await discoveryNode(db, projectId))?.id ?? null;
}

function stored(outcome: DiscoveryOutcome, bug: boolean, constraints: string[]): Omit<ProjectTaskDiscovery, "label" | "open"> {
  const status = STATUS[outcome.verdict];
  const blocked = outcome.verdict === "blocked";
  const missing = blocked ? outcome.blockers.map((item) => item.unblock ?? item.summary).join(" ") : null;
  return {
    status,
    inspected: outcome.brief?.inspected ?? [],
    couldNotInspect: outcome.reasons.filter((item) => item.code === "could_not_inspect" || item.code === "repo_unreadable" || item.code === "repo_not_read").map((item) => item.summary),
    risks: outcome.brief?.risks ?? outcome.blockers.map((item) => item.summary),
    summary: outcome.headline,
    recommendation: outcome.verdict === "ready" ? "proceed" : outcome.verdict === "split" || outcome.verdict === "options" ? outcome.verdict : null,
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
    // Approaches to choose among wait on the ticket for the user's choice.
    options: outcome.options ?? [],
    constraints,
    choice: null,
    workstreamId: null,
    updatedAt: new Date().toISOString(),
    // Discovery could not judge at all: a failed turn, not a question for a person.
    failed: outcome.reasons.some((item) => item.code === TURN_FAILED),
  };
}

async function save(db: Db, taskId: string, outcome: DiscoveryOutcome, bug: boolean, constraints: string[]): Promise<void> {
  const record = stored(outcome, bug, constraints);
  await db.rows(`update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1`, [taskId, JSON.stringify(record)]);
}

function judgement(outcome: DiscoveryOutcome, repoId: string | null, delivery: WorkflowPublishResult): DiscoveryJudgement {
  return { verdict: outcome.verdict, headline: outcome.headline, repoId, delivery };
}

const PENDING = "Discovery is inspecting this package. Engineering starts when it finishes.";

function asObject(value: unknown): Record<string, unknown> | null {
  if (typeof value === "string") {
    try {
      return asObject(JSON.parse(value));
    } catch {
      return null;
    }
  }
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

function ticketLine(objective: string, label: string): string | null {
  const match = new RegExp(`^${label}: (\\S+)`, "m").exec(objective);
  return match?.[1] ?? null;
}

function objectiveFor(taskId: string, observed: DiscoverySnapshot, payload: Record<string, unknown>): string {
  const repos = observed.repositories.map((repo) => `- ${repo.name} (${repo.id})`).join("\n");
  return [
    `Ticket: ${taskId}`,
    `Actor: ${typeof payload.actorId === "string" ? payload.actorId : "discovery"}`,
    `Trigger: ${typeof payload.trigger === "string" ? payload.trigger : "workflow"}`,
    `Title: ${observed.package.title}`,
    "",
    observed.package.objective,
    "",
    "Repositories in this project. Read every one, not only the one the ticket names:",
    repos || "(none)",
    "",
    "Write discovery.json only. Include summary, inspected, couldNotInspect, risks, questions, touches, proposal or null, gaps, signals (ci, contracts, read per repository), reproduction or null, and options (two or more materially different approaches, or empty). Do not choose the verdict or the approach, and do not implement.",
  ].join("\n");
}

async function emitOutcome(
  db: Db,
  projectId: string,
  taskId: string,
  outcome: DiscoveryOutcome,
  bug: boolean,
  payload: Record<string, unknown>,
  constraints: string[] = [],
): Promise<DiscoveryJudgement> {
  const nodeId = await sourceNodeId(db, projectId);
  await save(db, taskId, outcome, bug, constraints);
  const emit = (type: "ticket.ready" | "work.state_changed", body: Record<string, unknown>) =>
    deliverWorkflowEvent(db, { projectId, type, sourceNodeId: nodeId, payload: { ...body, taskId, fromDiscovery: true } });
  if (outcome.verdict === "ready" && outcome.brief) {
    const delivery = await emit("ticket.ready", {
      verdict: "ready",
      repoId: outcome.brief.repoId,
      actorId: payload.actorId ?? null,
      trigger: payload.trigger ?? null,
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
    ...(outcome.options ? { options: outcome.options } : {}),
  });
  return judgement(outcome, null, delivery);
}

/**
 * Queue a discovery turn for `ticket.ready`. The verdict is recorded when the
 * worker's JSON comes back. An event this container already emitted is ignored.
 * The turn runs on the harness chosen for `node` (the node the event was
 * delivered to, else the project's discovery node), or the project worker
 * default; one that cannot run is reported as `needs_human`.
 */
export async function handleTicketReady(
  db: Db,
  projectId: string,
  payload: Record<string, unknown>,
  turns?: DiscoveryTurns,
  node?: ProjectWorkflowNode | null,
): Promise<DiscoveryReceipt> {
  if (payload.fromDiscovery === true) {
    return {
      verdict: "ready",
      headline: "Discovery already judged this package.",
      repoId: typeof payload.repoId === "string" ? payload.repoId : null,
      passthrough: true,
      delivery: { deliveries: [], results: [] },
    };
  }
  const taskId = typeof payload.taskId === "string" ? payload.taskId.trim() : "";
  const target = node ?? (await discoveryNode(db, projectId));
  const nodeId = target?.id ?? null;
  const emit = (body: Record<string, unknown>) =>
    deliverWorkflowEvent(db, {
      projectId,
      type: "work.state_changed",
      sourceNodeId: nodeId,
      payload: { ...body, taskId, fromDiscovery: true },
    });
  if (!taskId) {
    const headline = "ticket.ready did not name a package.";
    const delivery = await emit({ verdict: "needs_human", headline });
    return { verdict: "needs_human", headline, repoId: null, delivery };
  }
  if (!turns) {
    const headline = "Discovery cannot start an agent turn on this host.";
    const delivery = await emit({ verdict: "needs_human", headline });
    return { verdict: "needs_human", headline, repoId: null, delivery };
  }
  const harness = await nodeTurnHarness(db, projectId, target, "Discovery");
  if ("error" in harness) {
    const headline = harness.error;
    const delivery = await emit({ verdict: "needs_human", headline });
    return { verdict: "needs_human", headline, repoId: null, delivery };
  }
  const observed = await observePackage(db, projectId, taskId, observeInput(payload));
  if (typeof observed === "string") {
    const delivery = await emit({ verdict: "needs_human", headline: observed });
    return { verdict: "needs_human", headline: observed, repoId: null, delivery };
  }
  const objective = objectiveFor(taskId, observed, payload);
  await turns.enqueue({
    agent: DISCOVERY_AGENT,
    projectId,
    projectTaskId: taskId,
    adapter: harness.adapter,
    ...(harness.model ? { model: harness.model } : {}),
    ...(harness.profileId ? { profileId: harness.profileId } : {}),
    title: `Discovery: ${observed.package.title}`.slice(0, 200),
    objective,
    instructions: [DISCOVERY_INSTRUCTIONS],
  });
  return { pending: true, headline: PENDING };
}

/**
 * The worker finished. Its JSON is the inspection; the verdict is computed
 * from that plus the repositories, design and work already in flight.
 */
export async function onDiscoveryResult(db: Db, result: NodeTurnResult): Promise<DiscoveryJudgement | null> {
  const turn = await db.one<{ project_id: string; objective: string }>(`select project_id, objective from node_turns where id = $1`, [result.turnId]);
  if (!turn) return null;
  const projectId = String(turn.project_id);
  const taskId = ticketLine(String(turn.objective), "Ticket");
  const payload = {
    actorId: ticketLine(String(turn.objective), "Actor"),
    trigger: ticketLine(String(turn.objective), "Trigger"),
  };
  if (!taskId) return null;
  if (result.status !== "completed") {
    const headline = result.error?.trim() || "Discovery did not finish inspecting this package.";
    return emitOutcome(db, projectId, taskId, needsHuman(headline), false, payload);
  }
  const found = asObject(result.output) ?? {};
  const input: ObserveInput = {
    ...(typeof found.repoId === "string" ? { repoId: found.repoId } : {}),
    ...(Array.isArray(found.touches) ? { touches: found.touches as ObserveInput["touches"] } : {}),
    ...(found.proposal && typeof found.proposal === "object" ? { proposal: found.proposal as ObserveInput["proposal"] } : {}),
    ...(Array.isArray(found.questions) ? { questions: found.questions.filter((item): item is string => typeof item === "string") } : {}),
    ...(Array.isArray(found.gaps) ? { gaps: found.gaps as ObserveInput["gaps"] } : {}),
    ...(Array.isArray(found.dependencies) ? { dependencies: found.dependencies as ObserveInput["dependencies"] } : {}),
    ...(Array.isArray(found.signals) ? { signals: found.signals as ObserveInput["signals"] } : {}),
    ...(found.reproduction && typeof found.reproduction === "object" ? { reproduction: found.reproduction as ObserveInput["reproduction"] } : {}),
    ...(Array.isArray(found.options) ? { options: found.options as ObserveInput["options"] } : {}),
  };
  const observed = await observePackage(db, projectId, taskId, input);
  if (typeof observed === "string") return emitOutcome(db, projectId, taskId, needsHuman(observed), false, payload);
  const snapshot: DiscoverySnapshot = {
    ...observed,
    summary: typeof found.summary === "string" ? found.summary : observed.summary,
    inspected: Array.isArray(found.inspected) ? found.inspected.filter((item): item is string => typeof item === "string") : observed.inspected,
    couldNotInspect: Array.isArray(found.couldNotInspect)
      ? found.couldNotInspect.filter((item): item is string => typeof item === "string")
      : observed.couldNotInspect,
    risks: Array.isArray(found.risks) ? found.risks.filter((item): item is string => typeof item === "string") : observed.risks,
  };
  const assessed = assessDiscovery(snapshot);
  if (!assessed.ok) return emitOutcome(db, projectId, taskId, needsHuman(assessed.error), observed.package.bug, payload);
  // The constraints the ticket states, which an option that breaks one quotes.
  const constraints = userConstraints(observed.package.objective);
  return emitOutcome(db, projectId, taskId, assessed.outcome, observed.package.bug, payload, constraints);
}

/** The reason code of an outcome that is discovery failing, not discovery asking. */
const TURN_FAILED = "turn_failed";

function needsHuman(headline: string): DiscoveryOutcome {
  const reason = { code: TURN_FAILED, summary: headline, unblock: null, effect: "needs_human" as const };
  return {
    verdict: "needs_human",
    headline,
    reasons: [reason],
    brief: null,
    children: null,
    blockers: [],
    questions: [headline],
    withheldSplit: null,
  };
}
