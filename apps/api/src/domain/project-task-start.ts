import type { ProjectTaskDesignSkip } from "@autopilot/contracts";
import type { Db } from "../db";
import { offeredCapabilities } from "./runtime-capabilities";

type Row = Record<string, any>;

/**
 * A workstream in one of these states still owns its ticket.
 *
 * `needs_action` covers a run parked on an approval; `ready_to_merge` still
 * owns the branch and would race a second worker, so a new start waits until
 * that work is finished or archived.
 */
export const ACTIVE_WORKSTREAM_STATUSES = [
  "queued",
  "running",
  "in_progress",
  "needs_action",
  "ready_for_review",
  "ready_to_merge",
] as const;

const ACTIVE_WORKSTREAM_SQL = ACTIVE_WORKSTREAM_STATUSES.map((status) => `'${status}'`).join(",");

export interface ActiveProjectTaskWork {
  workstreamId: string;
  status: string;
  awaitingApproval: boolean;
}

/**
 * The workstream currently owning a ticket, if any.
 *
 * The query also catches a pending execution approval whose projection has not
 * landed yet, so two quick drops cannot both create an approval.
 */
export async function activeProjectTaskWork(
  db: Db,
  projectTaskId: string,
): Promise<ActiveProjectTaskWork | null> {
  const row = await db.one<Row>(
    `select w.id, w.status,
            exists(
              select 1 from runs r
               where r.workstream_id = w.id and r.status = 'pending_approval'
            ) as awaiting_approval
       from workstreams w
      where w.project_task_id = $1 and w.archived = false
        and (
          w.status in (${ACTIVE_WORKSTREAM_SQL})
          or exists(
            select 1 from runs r
             where r.workstream_id = w.id and r.status = 'pending_approval'
          )
        )
      order by w.created_at desc
      limit 1`,
    [projectTaskId],
  );
  if (!row) return null;
  return {
    workstreamId: String(row.id),
    status: String(row.status),
    awaitingApproval: row.awaiting_approval === true,
  };
}

/** The human skip recorded on a feature ticket, or null when its gate is not skipped. */
export function designSkipFromRow(row: Row): ProjectTaskDesignSkip | null {
  if (row.design_skipped_at == null) return null;
  const at = row.design_skipped_at;
  return {
    reason: String(row.design_skip_reason ?? ""),
    skippedBy: String(row.design_skipped_by ?? ""),
    skippedAt: at instanceof Date ? at.toISOString() : new Date(at).toISOString(),
  };
}

/** The design ticket linked to a feature ticket: the first one created, cancelled or not. */
export async function findDesignTicketForFeature(db: Db, featureTaskId: string): Promise<Row | null> {
  return db.one<Row>(
    `select * from project_tasks
      where kind = 'design' and design_for_task_id = $1
      order by created_at asc limit 1`,
    [featureTaskId],
  );
}

export interface ProjectTaskDesignBlock {
  designTaskId: string;
  designTaskTitle: string;
  stage: string | null;
  reviewStatus: string | null;
}

/**
 * Whether a feature ticket is still blocked by its linked design ticket.
 *
 * Mirrors the board's blocked-by-design rule: only an existing, non-cancelled
 * design ticket can block. Approval means the review is approved/handed off or
 * it has pinned a spec; a feature that already carries the pinned spec is also
 * unblocked, even if the review row is older than the link.
 */
export async function projectTaskDesignBlock(
  db: Db,
  task: Row,
): Promise<ProjectTaskDesignBlock | null> {
  if (String(task.kind ?? "feature") === "design") return null;
  if (task.design_spec_version_id != null && String(task.design_spec_version_id).trim()) return null;
  if (designSkipFromRow(task)) return null;

  const design = await findDesignTicketForFeature(db, String(task.id));
  if (!design) return null;
  if (String(design.status) === "cancelled") return null;

  const review = await db.one<Row>(
    `select * from design_reviews
      where project_task_id = $1 or design_for_task_id = $2
      order by updated_at desc
      limit 1`,
    [String(design.id), String(task.id)],
  );
  const reviewStatus = review ? String(review.status ?? "in_progress") : null;
  if (review && review.pinned_spec_version_id != null) return null;
  if (reviewStatus === "approved" || reviewStatus === "handed_off") return null;

  return {
    designTaskId: String(design.id),
    designTaskTitle: String(design.title),
    stage: review?.stage == null ? null : String(review.stage),
    reviewStatus,
  };
}

export function projectTaskDesignBlockMessage(block: ProjectTaskDesignBlock): string {
  const where = block.stage ? `stage ${block.stage}` : "not started";
  return (
    `This ticket is blocked by design "${block.designTaskTitle}" (${where}). ` +
    "Approve the design and pin its spec before starting a worker."
  );
}

export type ProjectRepoChoice =
  | { ok: true; repoId: string | undefined }
  | { ok: false; reason: "ambiguous" | "unknown"; repos: Array<{ id: string; name: string }> };

/**
 * The repository new work in a project goes to. A project with several has no
 * meaningful default, so one must be named, by id or by name; with one or
 * none, omitting it leaves the choice to the task's own default.
 */
export async function projectRepoChoice(db: Db, projectId: string, requested?: string): Promise<ProjectRepoChoice> {
  const rows = await db.rows<Row>(`select id,name from repos where project_id=$1 order by sort_order asc, created_at asc`, [projectId]);
  const repos = rows.map((repo) => ({ id: String(repo.id), name: String(repo.name) }));
  const wanted = requested?.trim();
  if (!wanted) return repos.length > 1 ? { ok: false, reason: "ambiguous", repos } : { ok: true, repoId: undefined };
  const match = repos.find((repo) => repo.id === wanted) ?? repos.find((repo) => repo.name.toLowerCase() === wanted.toLowerCase());
  return match ? { ok: true, repoId: match.id } : { ok: false, reason: "unknown", repos };
}

/** One connected computer's agent slots, as the dispatcher sees them. */
export interface AgentSlots {
  runtimeId: string;
  /** Its "Agents at once" limit (`agentsPerComputer`). */
  max: number;
  /** Turns leased to it right now: runs, PM turns and design stages. */
  active: number;
}

/** The fleet's real capacity: every computer that can be leased work, and the work waiting for a slot. */
export interface AgentCapacity {
  computers: Array<AgentSlots & { name: string }>;
  /** Runs and chat turns queued for a slot, across every project. */
  queued: number;
}

/**
 * The capacity a new start would draw from.
 *
 * The only concurrency limit is each computer's "Agents at once"; harnesses
 * and accounts have none (`agentsPerComputer`). Queued work counts against it
 * because it takes the next free slot before anything started now.
 */
export async function agentCapacity(db: Db, slots: AgentSlots[]): Promise<AgentCapacity> {
  if (slots.length === 0) return { computers: [], queued: 0 };
  const runtimes = await db.rows<Row>(`select id, name, capabilities from runtimes where id = any($1::text[])`, [
    slots.map((slot) => slot.runtimeId),
  ]);
  // Only work a connected computer could take competes for its slots; work
  // the dispatcher holds for another reason (`waiting`) takes none.
  const adapters = [...new Set(runtimes.flatMap((row) => (offeredCapabilities(row.capabilities).adapters as string[] | undefined) ?? []))];
  const queued = await db.one<Row>(
    `select (select count(*) from runs where status in ('queued','recovering') and waiting is null and adapter = any($1::text[]))::int
          + (select count(*) from chat_turns where status = 'queued' and waiting is null and adapter = any($1::text[]))::int as n`,
    [adapters],
  );
  const nameOf = new Map(runtimes.map((row) => [String(row.id), String(row.name ?? "")]));
  return {
    computers: slots.map((slot) => ({ ...slot, name: nameOf.get(slot.runtimeId) || slot.runtimeId })),
    queued: Number(queued?.n ?? 0),
  };
}

/**
 * Why a new worker cannot start now, or null when a slot is free.
 *
 * Only a genuinely full fleet refuses. With no computer connected nothing is
 * refused: the work queues and starts when one connects, as it always has.
 */
export function agentCapacityRefusal(capacity: AgentCapacity): string | null {
  const { computers, queued } = capacity;
  if (computers.length === 0) return null;
  const limit = computers.reduce((sum, computer) => sum + computer.max, 0);
  const running = computers.reduce((sum, computer) => sum + Math.min(computer.active, computer.max), 0);
  if (running + queued < limit) return null;
  const each = computers.map((computer) => `${computer.name} runs ${Math.min(computer.active, computer.max)} of ${computer.max}`).join(", ");
  const waiting = queued > 0 ? ` and ${queued} more ${queued === 1 ? "is" : "are"} queued` : "";
  return (
    `Every agent slot is in use: ${each} agents at once${waiting}. ` +
    "Harness accounts are not the limit. " +
    "A slot frees up as soon as running work finishes; start this work then, or raise Agents at once in Settings → Computers."
  );
}

/**
 * Does this project's planning policy require an approval before a worker
 * starts?
 *
 * This intentionally mirrors the PM's delegation rule: Delegate may start
 * directly, while Review and Board park the start as an approval. It is a read
 * of the existing autonomy setting, not a new policy.
 */
export function boardStartRequiresApproval(autonomy: string | null | undefined): boolean {
  return autonomy !== "delegate";
}
