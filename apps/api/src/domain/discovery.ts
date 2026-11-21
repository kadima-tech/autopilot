import {
  DISCOVERY_OPEN_STATUSES,
  DiscoveryRecordSchema,
  discoveryMessage,
  type DiscoveryDecisionKind,
  type DiscoveryPackage,
  type DiscoveryRecordInput,
  type DiscoveryStatus,
  type ProjectTaskDiscovery,
  type ProjectTaskDiscoveryDecision,
  DISCOVERY_STATE_LABELS,
} from "@autopilot/contracts/discovery";
import type { Db } from "../db";

type Row = Record<string, any>;

/**
 * Discovery: the first phase of an engineering run.
 *
 * The record lives on the ticket (`project_tasks.discovery`), so the board, the
 * ticket page and the run conversation read one state. The agent writes it
 * with `autopilot discovery record`; the PM (or the ticket's own decision form)
 * resolves an open one, never the engineering agent. Nothing here starts,
 * splits or implements anything: the callers do, after the checks below.
 */

/** Only engineering (feature) tickets are discovered; design tickets run in Design. */
export function discoveryApplies(task: Row | null | undefined): boolean {
  return task != null && String(task.kind ?? "feature") !== "design";
}

const asList = (value: unknown): string[] => (Array.isArray(value) ? value.map((item) => String(item)) : []);

function asPackages(value: unknown): DiscoveryPackage[] {
  if (!Array.isArray(value)) return [];
  return value.map((item) => ({ title: String(item?.title ?? ""), risk: String(item?.risk ?? "") }));
}

function asDecision(value: any): ProjectTaskDiscoveryDecision | null {
  if (!value || typeof value !== "object") return null;
  return {
    kind: value.kind === "split" ? "split" : "accept_risk",
    decidedBy: String(value.decidedBy ?? ""),
    decidedAt: String(value.decidedAt ?? ""),
    accepted: asList(value.accepted),
    packages: asPackages(value.packages),
    createdTaskIds: asList(value.createdTaskIds),
  };
}

/** The stored record, or null when the ticket has none (or it does not apply). */
export function discoveryFromRow(row: Row): ProjectTaskDiscovery | null {
  if (!discoveryApplies(row)) return null;
  let raw = row.discovery;
  if (typeof raw === "string") {
    try {
      raw = JSON.parse(raw);
    } catch {
      return null;
    }
  }
  if (!raw || typeof raw !== "object") return null;
  const status = (DISCOVERY_STATE_LABELS as Record<string, string>)[raw.status] ? (raw.status as DiscoveryStatus) : null;
  if (!status) return null;
  return {
    status,
    inspected: asList(raw.inspected),
    couldNotInspect: asList(raw.couldNotInspect),
    risks: asList(raw.risks),
    summary: String(raw.summary ?? ""),
    recommendation: raw.recommendation === "proceed" || raw.recommendation === "split" ? raw.recommendation : null,
    missingAccess: raw.missingAccess ? String(raw.missingAccess) : null,
    packages: asPackages(raw.packages),
    decision: asDecision(raw.decision),
    workstreamId: raw.workstreamId ? String(raw.workstreamId) : null,
    updatedAt: String(raw.updatedAt ?? ""),
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
}

function toStored(discovery: ProjectTaskDiscovery): Omit<ProjectTaskDiscovery, "label" | "open"> {
  const { label: _label, open: _open, ...stored } = discovery;
  return stored;
}

async function save(db: Db, taskId: string, discovery: ProjectTaskDiscovery): Promise<void> {
  await db.rows(`update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1`, [
    taskId,
    JSON.stringify(toStored(discovery)),
  ]);
}

function fresh(status: DiscoveryStatus, workstreamId: string | null): ProjectTaskDiscovery {
  return {
    status,
    inspected: [],
    couldNotInspect: [],
    risks: [],
    summary: "",
    recommendation: null,
    missingAccess: null,
    packages: [],
    decision: null,
    workstreamId,
    updatedAt: new Date().toISOString(),
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
}

/**
 * Why a worker may not start on this ticket yet, or null when it may.
 *
 * A split waiting on the user, or already recorded, never starts a worker: the
 * packages are the work. A blocked discovery may start again, which is how the
 * agent retries once the access it named is supplied.
 */
export function discoveryStartBlock(row: Row): string | null {
  const discovery = discoveryFromRow(row);
  if (!discovery) return null;
  if (discovery.status === "split_proposed") {
    return "Discovery recommends splitting this ticket and is waiting on you. Split it, adjust the split or accept the risk before starting a worker.";
  }
  if (discovery.status === "split_recorded") {
    return "This ticket was split into work packages. Start one of the packages instead.";
  }
  return null;
}

export const DISCOVERY_RECORD_COMMAND = "autopilot discovery record";

const DISCOVERY_PROMPT = `## Discovery comes first

This is an engineering ticket, so this run starts with discovery. Do not write or change code yet.

1. Inspect the current state of the system and the access you have to it: read the relevant code, configuration, tests and anything the ticket depends on.
2. Record what you found, then act on your own conclusion:

    ${DISCOVERY_RECORD_COMMAND} --input '{"recommendation":"proceed","summary":"<what you found>","inspected":["<what you inspected>"],"risks":["<risk>"]}'

Recommendations:
- \`proceed\`: the ticket can be implemented as specified. Everything you needed was inspected (\`couldNotInspect\` must be empty). Record it, then continue straight into implementation in this run.
- \`split\`: the ticket should be split into several work packages to de-risk it. Add \`packages\`: at least two objects \`{"title":"<package>","risk":"<the risk this package removes>"}\`. Record it, then stop: end this run with a short summary. Do not implement anything. You never create the packages and never start them; the user decides whether to split as suggested, adjust the split or accept the risk.
- \`blocked\`: you cannot inspect something you need (a repository, a service, a queue, credentials). Add \`missingAccess\` naming exactly what access is missing and \`couldNotInspect\` listing what you could not see. Record it, then stop. Never guess, never judge on an unverified picture, and never use the user's credentials to get further.

Record exactly once. The record is the ticket's discovery result; keep \`inspected\`, \`couldNotInspect\` and \`risks\` short and specific.`;

function acceptedPrompt(discovery: ProjectTaskDiscovery): string {
  const accepted = discovery.decision?.accepted ?? [];
  return `## Discovery is done

Discovery recommended splitting this ticket. The user reviewed it and accepted the risk, so implement the ticket as specified. Do not run discovery again and do not record a recommendation.${
    accepted.length ? `\n\nRisks accepted:\n${accepted.map((risk) => `- ${risk}`).join("\n")}` : ""
  }`;
}

const OPEN_PROMPT = `## Discovery is open

A discovery decision on this ticket is waiting on the user. Do not implement anything. Say that it is waiting, then stop.`;

/**
 * What a run on this ticket is told about discovery, and the record it starts.
 *
 * Called when the lease is granted, so the ticket shows "Discovering" exactly
 * while a run is inspecting. Returns the text appended to the run's objective:
 * empty for a ticket that does not get discovery or that has already settled.
 */
export async function prepareDiscoveryRun(
  db: Db,
  projectTaskId: string | null | undefined,
  workstreamId: string,
): Promise<{ prompt: string; supersededWorkstreamId: string | null }> {
  const none = { prompt: "", supersededWorkstreamId: null };
  if (!projectTaskId) return none;
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
  if (!discoveryApplies(task)) return none;
  const current = discoveryFromRow(task!);
  if (current?.status === "risk_accepted") return { ...none, prompt: `\n\n${acceptedPrompt(current)}` };
  if (current?.status === "split_proposed") return { ...none, prompt: `\n\n${OPEN_PROMPT}` };
  if (current && !["discovering", "blocked"].includes(current.status)) return none;
  // First run, a retry, or a re-run after access was supplied: discover again.
  // A block raised by an earlier run is superseded by this one.
  await save(db, projectTaskId, fresh("discovering", workstreamId));
  return {
    prompt: `\n\n${DISCOVERY_PROMPT}`,
    supersededWorkstreamId:
      current?.status === "blocked" && current.workstreamId && current.workstreamId !== workstreamId ? current.workstreamId : null,
  };
}

export type DiscoveryRecordResult =
  | { ok: true; discovery: ProjectTaskDiscovery; message: string; next: string }
  | { ok: false; error: string };

/**
 * The agent's record of what it found. Refuses anything that would put an
 * unverified picture on the ticket: a proceed or split with something left
 * uninspected, a block that does not name the access, a split of fewer than
 * two packages, or a second record once discovery has settled.
 */
export async function recordDiscovery(
  db: Db,
  projectTaskId: string | null | undefined,
  workstreamId: string,
  rawInput: unknown,
): Promise<DiscoveryRecordResult> {
  const task = projectTaskId ? await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]) : null;
  if (!task || !discoveryApplies(task)) {
    return { ok: false, error: "Discovery applies to engineering tickets only; this run is not on one." };
  }
  const current = discoveryFromRow(task);
  if (!current || current.status !== "discovering") {
    return {
      ok: false,
      error: current
        ? `Discovery is already recorded (${current.label}). It is recorded once per run.`
        : "Discovery has not started on this ticket.",
    };
  }
  const parsed = DiscoveryRecordSchema.safeParse(rawInput);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    return { ok: false, error: `Invalid discovery record: ${issue?.path.join(".") || "input"} ${issue?.message ?? ""}`.trim() };
  }
  const input: DiscoveryRecordInput = parsed.data;
  const problem = discoveryRecordProblem(input);
  if (problem) return { ok: false, error: problem };

  const status: DiscoveryStatus =
    input.recommendation === "blocked" ? "blocked" : input.recommendation === "split" ? "split_proposed" : "proceed";
  const discovery: ProjectTaskDiscovery = {
    ...fresh(status, workstreamId),
    inspected: input.inspected,
    couldNotInspect: input.couldNotInspect,
    risks: input.risks,
    summary: input.summary,
    // A block records no recommendation: it was not judged on a verified picture.
    recommendation: input.recommendation === "blocked" ? null : input.recommendation,
    missingAccess: input.recommendation === "blocked" ? input.missingAccess ?? null : null,
    packages: input.recommendation === "split" ? input.packages : [],
  };
  await save(db, String(task.id), discovery);
  const next =
    status === "proceed"
      ? "Recorded. Continue into implementation."
      : status === "split_proposed"
        ? "Recorded. The user decides whether to split. Stop now and do not implement anything."
        : "Recorded. Stop now: nothing is implemented until the access is supplied.";
  return { ok: true, discovery, message: discoveryMessage(discovery), next };
}

/** The rule behind "never judge an unverified picture"; null when the record is acceptable. */
export function discoveryRecordProblem(input: DiscoveryRecordInput): string | null {
  if (input.recommendation === "blocked") {
    if (!input.missingAccess) return "A blocked discovery must name the missing access (missingAccess).";
    return null;
  }
  if (input.inspected.length === 0) return "Say what you inspected before recommending anything.";
  if (input.couldNotInspect.length > 0) {
    return "You listed something you could not inspect, so there is no verified picture to recommend on. Record recommendation \"blocked\" and name the missing access.";
  }
  if (input.recommendation === "split" && input.packages.length < 2) {
    return "A split recommendation needs at least two work packages, each with the risk it removes.";
  }
  return null;
}

export type DiscoveryDecisionResult =
  | { ok: true; discovery: ProjectTaskDiscovery; message: string; workstreamId: string | null; kind: DiscoveryDecisionKind }
  | { ok: false; error: string };

/**
 * Why an open discovery cannot be decided, or null when it can.
 *
 * Only a split waiting on the user is a decision; a block is answered by
 * supplying the access, and a settled discovery is already recorded.
 */
export function discoveryDecisionBlock(discovery: ProjectTaskDiscovery | null): string | null {
  if (!discovery) return "This ticket has no discovery to decide.";
  if (discovery.status === "blocked") {
    return "Discovery is blocked on missing access, so there is nothing to decide yet. Supply the access and start the ticket again.";
  }
  if (discovery.status !== "split_proposed") {
    return `There is no split decision open on this ticket (${discovery.label}).`;
  }
  return null;
}

/** Why the packages of a split decision are not usable, or null when they are. */
export function discoverySplitProblem(packages: DiscoveryPackage[]): string | null {
  return packages.length < 2 ? "A split needs at least two work packages." : null;
}

/**
 * A human decides an open split recommendation.
 *
 * `split` creates the packages as ordinary backlog tickets through
 * `createPackage` (never started, never ordered); `accept_risk` records which
 * risks were accepted. Either way the decision, who made it and when stay on
 * the ticket. The caller starts the work for an accepted risk.
 */
export async function decideDiscovery(
  db: Db,
  input: { taskId: string; decision: DiscoveryDecisionKind; packages: DiscoveryPackage[] },
  actorId: string,
  createPackage: (task: Row, pkg: DiscoveryPackage) => Promise<string | null>,
): Promise<DiscoveryDecisionResult> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [input.taskId]);
  if (!task) return { ok: false, error: "Unknown planning task" };
  const current = discoveryFromRow(task);
  const blocked = discoveryDecisionBlock(current);
  if (blocked) return { ok: false, error: blocked };
  const discovery = current!;
  const decidedAt = new Date().toISOString();
  let decision: ProjectTaskDiscoveryDecision;
  let status: DiscoveryStatus;
  let packages = discovery.packages;
  if (input.decision === "split") {
    packages = input.packages.length ? input.packages : discovery.packages;
    const problem = discoverySplitProblem(packages);
    if (problem) return { ok: false, error: problem };
    const createdTaskIds: string[] = [];
    for (const pkg of packages) {
      const id = await createPackage(task, pkg);
      if (!id) return { ok: false, error: `The work package "${pkg.title}" could not be created.` };
      createdTaskIds.push(id);
    }
    decision = { kind: "split", decidedBy: actorId, decidedAt, accepted: [], packages, createdTaskIds };
    status = "split_recorded";
  } else {
    const accepted = [...new Set([...discovery.risks, ...discovery.packages.map((pkg) => pkg.risk)])];
    decision = { kind: "accept_risk", decidedBy: actorId, decidedAt, accepted, packages: [], createdTaskIds: [] };
    status = "risk_accepted";
  }
  const next: ProjectTaskDiscovery = {
    ...discovery,
    status,
    packages,
    decision,
    updatedAt: decidedAt,
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
  await save(db, String(task.id), next);
  const message =
    input.decision === "split"
      ? `Split recorded by ${actorId}. Created ${packages.map((pkg) => pkg.title).join(" and ")}. The packages remain unstarted.`
      : `Risk accepted by ${actorId}: ${decision.accepted.join("; ") || "no specific risk named"}. Continuing implementation.`;
  return { ok: true, discovery: next, message, workstreamId: discovery.workstreamId, kind: input.decision };
}
