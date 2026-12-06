/**
 * The snapshot discovery judges, gathered from the project rather than from
 * one repository checkout.
 *
 * CI and contract signals are not invented. A caller that has read them
 * (the ticket.ready payload, or a later CI event) passes them in `signals`.
 * A repository with no signal is recorded as `none`, which does not block;
 * `unknown` is reserved for a check that exists and was not read.
 */

import { ticketIsBug, type ReproductionHow } from "@autopilot/contracts/discovery";
import type { Db } from "../../apps/plugin-host/src/db";
import { projectTaskDesignBlock, designSkipFromRow } from "../../apps/plugin-host/src/domain/project-task-start";
import { ACTIVE_WORKSTREAM_STATUSES } from "@autopilot/contracts";
import type { DiscoveryCi, DiscoveryContracts, DiscoverySnapshot } from "./assess";

type Row = Record<string, any>;

export interface DiscoverySignal {
  repoId: string;
  read?: DiscoverySnapshot["repositories"][number]["read"];
  unreadReason?: string | null;
  ci?: DiscoveryCi;
  contracts?: DiscoveryContracts;
}

export interface ObserveInput {
  repoId?: string | null;
  touches?: DiscoverySnapshot["touches"];
  proposal?: DiscoverySnapshot["proposal"];
  questions?: string[];
  gaps?: DiscoverySnapshot["gaps"];
  dependencies?: DiscoverySnapshot["dependencies"];
  signals?: DiscoverySignal[];
  reproduction?: DiscoverySnapshot["reproduction"];
  /** The approaches the turn found; `assessDiscovery` checks them. */
  options?: DiscoverySnapshot["options"];
}

const ACTIVE = new Set<string>(ACTIVE_WORKSTREAM_STATUSES);

function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  if (typeof value === "string") return null;
  return value as Record<string, unknown>;
}

function json(value: unknown): Record<string, unknown> | null {
  if (typeof value === "string") {
    try {
      return asRecord(JSON.parse(value));
    } catch {
      return null;
    }
  }
  return asRecord(value);
}

/** What `ticket.ready` may carry for discovery, ignoring anything else. */
export function observeInput(payload: Record<string, unknown>): ObserveInput {
  const input: ObserveInput = {};
  if (typeof payload.repoId === "string" && payload.repoId.trim()) input.repoId = payload.repoId.trim();
  if (Array.isArray(payload.touches)) input.touches = payload.touches as DiscoverySnapshot["touches"];
  if (payload.proposal && typeof payload.proposal === "object") input.proposal = payload.proposal as DiscoverySnapshot["proposal"];
  if (Array.isArray(payload.questions)) input.questions = payload.questions.filter((item): item is string => typeof item === "string");
  if (Array.isArray(payload.gaps)) input.gaps = payload.gaps as DiscoverySnapshot["gaps"];
  if (Array.isArray(payload.dependencies)) input.dependencies = payload.dependencies as DiscoverySnapshot["dependencies"];
  if (Array.isArray(payload.signals)) input.signals = payload.signals as DiscoverySignal[];
  const reproduction = asRecord(payload.reproduction);
  if (reproduction && typeof reproduction.how === "string" && typeof reproduction.command === "string" && typeof reproduction.observed === "string") {
    input.reproduction = {
      how: reproduction.how as ReproductionHow,
      target: typeof reproduction.target === "string" ? reproduction.target : null,
      command: reproduction.command,
      observed: reproduction.observed,
    };
  }
  return input;
}

function storedReproduction(raw: Record<string, unknown> | null): DiscoverySnapshot["reproduction"] {
  const reproduction = asRecord(raw?.reproduction);
  if (!reproduction || typeof reproduction.command !== "string" || typeof reproduction.before !== "string") return null;
  if (reproduction.how !== "investigate" && reproduction.how !== "tool" && reproduction.how !== "test") return null;
  return {
    how: reproduction.how,
    target: typeof reproduction.target === "string" ? reproduction.target : null,
    command: reproduction.command,
    observed: reproduction.before,
  };
}

/**
 * One package, every repository the project has, and the work already in
 * flight. Returns the error `assessDiscovery` would, when the ticket is gone.
 */
export async function observePackage(db: Db, projectId: string, taskId: string, input: ObserveInput = {}): Promise<DiscoverySnapshot | string> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1 and project_id = $2`, [taskId, projectId]);
  if (!task) return "This project has no ticket with that id.";
  const repos = await db.rows<Row>(
    `select id, name, remote_url from repos where project_id = $1 order by sort_order asc, created_at asc`,
    [projectId],
  );
  const work = await db.rows<Row>(
    `select id, title, project_task_id, repo_id, status from workstreams
      where project_id = $1 and archived = false`,
    [projectId],
  );
  const others = await db.rows<Row>(
    `select id, title, status from project_tasks
      where project_id = $1 and id <> $2 and kind <> 'design' and status in ('in_progress', 'in_review')`,
    [projectId, taskId],
  );

  const signals = new Map((input.signals ?? []).map((signal) => [signal.repoId, signal]));
  const metadata = json(task.external_metadata);
  const bug = ticketIsBug({ labels: metadata?.labels, objective: task.objective });
  const kind = text(task.kind) === "design" ? "design" : "engineering";
  const stored = json(task.discovery);
  const design = await designOf(db, task);

  const conflicts: DiscoverySnapshot["conflicts"] = [];
  const dependencies: DiscoverySnapshot["dependencies"] = [...(input.dependencies ?? [])].slice(0, 20);
  for (const row of work) {
    if (text(row.project_task_id) !== taskId || !ACTIVE.has(text(row.status))) continue;
    conflicts.push({
      id: text(row.id),
      title: text(row.title) || text(row.id),
      kind: "same_ticket",
      repoId: text(row.repo_id) || null,
      summary: `${text(row.title) || "A worker"} is already working this ticket.`,
    });
  }
  const namedRepo = input.repoId ?? null;
  for (const row of work) {
    if (text(row.project_task_id) === taskId || !ACTIVE.has(text(row.status))) continue;
    if (!namedRepo || text(row.repo_id) !== namedRepo) continue;
    conflicts.push({
      id: text(row.id),
      title: text(row.title) || text(row.id),
      kind: "same_repo",
      repoId: namedRepo,
      summary: `${text(row.title) || "Other work"} is in flight in this repository.`,
    });
  }
  for (const row of others) {
    if (dependencies.length >= 20 || dependencies.some((item) => item.id === text(row.id))) continue;
    dependencies.push({
      id: text(row.id),
      title: text(row.title) || text(row.id),
      kind: "ticket",
      blocks: false,
      repoId: null,
    });
  }

  const names = repos.map((repo) => text(repo.name) || text(repo.id));
  const listed = names.slice(0, 12).join(", ");
  const inspected = [
    names.length ? `repositories ${listed}${names.length > 12 ? ` and ${names.length - 12} more` : ""}` : "no repositories in the project",
    `${others.length} other ticket${others.length === 1 ? "" : "s"} in progress`,
    `${work.length} open workstream${work.length === 1 ? "" : "s"}`,
  ];

  return {
    package: {
      id: taskId,
      title: text(task.title) || taskId,
      objective: text(task.objective),
      bug,
      kind,
      repoId: namedRepo,
      requestedRepoName: null,
    },
    repositories: repos.map((repo) => {
      const signal = signals.get(text(repo.id));
      return {
        id: text(repo.id),
        name: text(repo.name) || text(repo.id),
        read: signal?.read ?? "read",
        unreadReason: signal?.unreadReason ?? null,
        ci: signal?.ci ?? "none",
        contracts: signal?.contracts ?? "none",
      };
    }),
    inspected,
    couldNotInspect: [],
    summary: text(task.objective).trim() || text(task.title).trim(),
    risks: [],
    questions: input.questions ?? [],
    dependencies,
    conflicts,
    gaps: input.gaps ?? [],
    touches: input.touches ?? [],
    proposal: input.proposal ?? null,
    design,
    reproduction: input.reproduction ?? storedReproduction(stored),
    options: input.options ?? [],
  };
}

async function designOf(db: Db, task: Row): Promise<DiscoverySnapshot["design"]> {
  if (text(task.kind) === "design") return { status: "not_required" };
  if (designSkipFromRow(task)) return { status: "skipped" };
  const block = await projectTaskDesignBlock(db, task);
  if (block) {
    return {
      status: "in_progress",
      designTaskId: block.designTaskId,
      designTaskTitle: block.designTaskTitle,
      stage: block.stage,
    };
  }
  if (task.needs_design === true && !text(task.design_spec_version_id)) return { status: "missing" };
  if (text(task.design_spec_version_id) || task.needs_design === true) return { status: "approved" };
  return { status: "not_required" };
}
