/**
 * The project brief a PM or breakout turn starts from.
 *
 * The planning context (`PlanningService.context`, the `autopilot planning
 * context` tool) is the complete live read. Pouring all of it into every turn
 * buries what needs judgement under settled history: finished tickets, merged
 * workstreams, promoted notes, whole model catalogs and usage windows that are
 * fine. The brief instead selects by relevance, not by age:
 *
 * - what needs a decision now: pending proposals, workstreams that are blocked,
 *   failed or asking something (with the worker's latest reply), memory candidates;
 * - what is moving: open tickets and active workstreams, as a compact index;
 * - the inbox: notes still waiting to be shaped;
 * - what the PM can use: ready harnesses with their default model and only the
 *   account limits that matter;
 * - recent worker reports;
 * - the initiatives in flight, each with its phases, items and evidence;
 * - each open workstream's repository as the forge last reported it (change
 *   request, CI) and how fresh those readings are (`repositorySync`).
 *
 * Settled history is reduced to counts. Nothing is cut mid-collection by
 * recency: an item is either relevant and kept whole, or settled and counted.
 */

import { PM_REPORT_EVENT } from "@autopilot/contracts";
import { ACTIVE_WORKSTREAM_STATUSES } from "@autopilot/contracts";

type Row = Record<string, any>;

/** How much of a worker's last reply the PM reads, so it can answer a question the worker asked. */
export const WORKSTREAM_REPLY_EXCERPT = 4000;
/** A workstream in one of these states still owns its ticket. */

/** Workstream states that wait on someone other than the worker. */
const DECISION_WORKSTREAM_STATUSES = new Set(["needs_action", "failed"]);
/** Ticket states that are settled history rather than open work. */
const CLOSED_TASK_STATUSES = new Set(["done", "cancelled"]);
/** Note states still waiting for the PM or the user to shape them. */
const INBOX_NOTE_STATUSES = new Set(["raw", "shaping"]);
/** A usage window at or above this share is worth knowing before starting work. */
const USAGE_WARNING_PERCENT = 80;
/** Worker reports the brief carries; older ones are already reflected in workstream state. */
const RECENT_REPORTS = 5;

export const TURN_BRIEF_HINT =
  "This is the turn brief: what needs a decision, what is open or moving, the note inbox and the usable harnesses. Settled history (closed tickets, finished workstreams, processed notes) is only counted. Read the complete live project with `autopilot planning context`, one ticket with `autopilot planning context --input '{\"taskId\":\"…\"}'`, or one workstream's conversation and its worker's full reply with `autopilot planning context --input '{\"workstreamId\":\"…\"}'`, when you need something the brief leaves out. The board index is not every ticket: find any ticket, open or settled, by its id, tracker identifier (such as COR-123), title, body or labels with `autopilot planning context --input '{\"query\":\"…\"}'`, and search before saying a ticket the user names does not exist or creating one that may already be there. A workstream's `repository` is its change request and CI as the forge last reported them, and the status can lag them (a change request closed without merging keeps a ready status); `repository.freshness` and `repositorySync` say when each reading was last confirmed, so say how old the information is when it is stale or failing instead of presenting it as current.";

const list = (value: unknown): Row[] => (Array.isArray(value) ? value : []);

/** Drop empty fields so a compact index stays compact. */
function compact(row: Row): Row {
  return Object.fromEntries(
    Object.entries(row).filter(([, value]) => value !== null && value !== undefined && value !== false && value !== "" && !(Array.isArray(value) && value.length === 0)),
  );
}

/** Count items by a field, for the history the brief does not list. */
export function countBy(items: Row[], field: string): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const item of items) {
    const key = String(item[field] ?? "unknown");
    counts[key] = (counts[key] ?? 0) + 1;
  }
  return counts;
}

function needsDecision(workstream: Row): boolean {
  return DECISION_WORKSTREAM_STATUSES.has(workstream.status) || list(workstream.attentions).length > 0;
}

function decisionWorkstream(workstream: Row): Row {
  const run = workstream.latestRun ?? {};
  return compact({
    id: workstream.id,
    projectTaskId: workstream.projectTaskId,
    title: workstream.title,
    status: workstream.status,
    repository: workstream.repository,
    attentions: list(workstream.attentions).map((attention) => compact({ kind: attention.kind, severity: attention.severity, title: attention.title, detail: attention.detail })),
    latestRun: compact({ status: run.status, summary: run.summary, reply: run.reply, error: run.error }),
  });
}

function proposal(pending: Row): Row {
  const action = pending.action ?? {};
  return compact({ id: pending.id, kind: action.kind, title: action.title, taskId: action.taskId, workstreamId: action.workstreamId, reason: pending.reason, createdAt: pending.createdAt });
}

function harnessAccount(account: Row): Row {
  const usage = account.usage ?? {};
  const nearLimit = list(usage.windows).filter((window) => typeof window.usedPercent === "number" && window.usedPercent >= USAGE_WARNING_PERCENT);
  return compact({
    profileId: account.profileId,
    name: account.name,
    credentialStatus: account.credentialStatus,
    // Healthy usage is the default and is left out; a problem or a window close
    // to its limit changes which account the PM should pick.
    usage: usage.status && usage.status !== "ok" ? compact({ status: usage.status, detail: usage.detail }) : null,
    nearLimit,
  });
}

/** Build the turn brief from the full planning context. */
export function turnBrief(context: Row): Row {
  const tasks = list(context.tasks);
  const workstreams = list(context.workstreams);
  const notes = list(context.notes);
  const harnesses = list(context.harnesses);
  const decisions = workstreams.filter(needsDecision);
  const active = workstreams.filter((workstream) => !needsDecision(workstream) && (ACTIVE_WORKSTREAM_STATUSES as readonly string[]).includes(workstream.status));
  const { instructions, ...settings } = context.settings ?? {};
  return compact({
    project: context.project,
    instructions,
    settings,
    plan: context.plan,
    // The living account of each outcome; the PM's summary must agree with it.
    initiatives: context.initiatives,
    needsDecision: compact({
      proposals: list(context.pendingActions).map(proposal),
      workstreams: decisions.map(decisionWorkstream),
      memoryCandidates: list(context.memoryCandidates).map((candidate) => compact({ id: candidate.id, statement: candidate.statement, taskId: candidate.taskId })),
    }),
    board: {
      counts: context.counts?.tasks ?? countBy(tasks, "status"),
      open: tasks.filter((task) => !CLOSED_TASK_STATUSES.has(task.status)).map(compact),
    },
    activeWork: active.map((workstream) => compact({ id: workstream.id, projectTaskId: workstream.projectTaskId, title: workstream.title, status: workstream.status, repository: workstream.repository })),
    // How fresh the repository readings above are; a stale or failing one is
    // the last thing the forge said, not necessarily what is true now.
    repositorySync: context.repositorySync,
    workstreamCounts: context.counts?.workstreams ?? countBy(workstreams, "status"),
    notes: {
      counts: context.counts?.notes ?? countBy(notes, "status"),
      inbox: notes.filter((note) => INBOX_NOTE_STATUSES.has(note.status)).map((note) => compact({ id: note.id, title: note.title, status: note.status, excerpt: note.excerpt })),
    },
    harnesses: {
      ready: harnesses.filter((harness) => harness.status === "ready").map((harness) => compact({
        adapter: harness.adapter,
        name: harness.name,
        projectWorkerDefault: harness.projectWorkerDefault,
        defaultModel: list(harness.models).find((model) => model.default)?.id,
        accounts: list(harness.accounts).map(harnessAccount),
      })),
      unavailable: harnesses.filter((harness) => harness.status !== "ready").map((harness) => compact({ adapter: harness.adapter, name: harness.name, status: harness.status })),
    },
    recentReports: list(context.recentPlanning).filter((event) => event.type === PM_REPORT_EVENT).slice(-RECENT_REPORTS).map((event) => event.payload),
    memory: context.memory,
    observedAt: context.observedAt,
  });
}
