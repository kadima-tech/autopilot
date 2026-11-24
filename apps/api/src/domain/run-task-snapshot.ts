import { createHash } from "node:crypto";
import type { RunContextSnapshot, RunContextState, RunTaskSnapshot, WorkstreamTaskSnapshot } from "@autopilot/contracts";
import type { Db } from "../db";
import { DESIGN_MISSING, type SuppliedDesign } from "./design-handoff";
import { getProjectTaskView } from "./project-tasks";

type Row = Record<string, any>;

/**
 * What identifies the ticket's content. A change to any of these makes the
 * run-start version out of date; status, ordering and sync metadata do not.
 */
function fingerprint(ticket: { title: string; objective: string; designSpec: { versionId: string } | null }): string {
  return createHash("sha256")
    .update(JSON.stringify([ticket.title, ticket.objective, ticket.designSpec?.versionId ?? null]))
    .digest("hex");
}

/**
 * Persist the ticket as the run starts, once per run.
 *
 * A retry that re-leases the same run keeps the first capture, like the memory
 * snapshot, so the record is what the worker was first given. A run with no
 * linked ticket records nothing.
 */
export async function captureRunTaskSnapshot(
  db: Db,
  input: {
    runId: string;
    projectTaskId: string | null | undefined;
    attachments: Array<{
      id: string;
      name: string;
      mimeType: string;
      size: number;
      readable?: boolean;
      reason?: string | null;
    }>;
  },
): Promise<void> {
  if (!input.projectTaskId) return;
  const ticket = await getProjectTaskView(db, input.projectTaskId);
  if (!ticket) return;
  const snapshot: RunTaskSnapshot = {
    taskId: ticket.id,
    title: ticket.title,
    description: ticket.objective,
    kind: ticket.kind,
    identifier: ticket.externalIdentifier,
    url: ticket.externalUrl,
    state: ticket.externalState?.name ?? null,
    designSpec: ticket.designSpec
      ? {
          reviewId: ticket.designSpec.reviewId,
          versionId: ticket.designSpec.versionId,
          version: ticket.designSpec.version,
          title: ticket.designSpec.title,
        }
      : null,
    designTicket: ticket.designTicket ? { id: ticket.designTicket.id, title: ticket.designTicket.title } : null,
    designFor: ticket.designForTaskId
      ? { id: ticket.designForTaskId, title: ticket.designForTaskTitle ?? "" }
      : null,
    attachments: input.attachments.map(({ id, name, mimeType, size, readable, reason }) => ({
      id,
      name,
      mimeType,
      size,
      readable: readable ?? true,
      reason: reason ?? null,
    })),
    fingerprint: fingerprint(ticket),
    capturedAt: new Date().toISOString(),
  };
  await db.rows(`update runs set task_snapshot = $2::jsonb where id = $1 and task_snapshot is null`, [
    input.runId,
    JSON.stringify(snapshot),
  ]);
}

/**
 * The ticket and context the workstream's latest run started from, set
 * against the ticket as it is now. Never substitutes live state for a missing
 * snapshot.
 */
export async function workstreamTaskSnapshot(db: Db, workstreamId: string): Promise<WorkstreamTaskSnapshot> {
  const run = await db.one<Row>(
    `select r.id, r.status, r.error, r.error_code, r.task_snapshot, r.context_snapshot, w.project_task_id
       from workstreams w
       left join runs r on r.workstream_id = w.id
      where w.id = $1
      order by r.created_at desc, r.attempt desc limit 1`,
    [workstreamId],
  );
  const snapshot = parseJson<RunTaskSnapshot>(run?.task_snapshot);
  const context = parseJson<RunContextSnapshot>(run?.context_snapshot);
  // A deleted ticket clears the workstream's link; the snapshot still names it.
  const taskId = run?.project_task_id == null ? (snapshot?.taskId ?? null) : String(run.project_task_id);
  const current = taskId ? await getProjectTaskView(db, taskId) : null;
  const status = run?.status == null ? null : String(run.status);
  return {
    runId: run?.id == null ? null : String(run.id),
    runStatus: status,
    taskId,
    snapshot,
    current: current ? { id: current.id, projectId: current.projectId, title: current.title } : null,
    changed: Boolean(snapshot && (!current || snapshot.fingerprint !== fingerprint(current))),
    context,
    designMissing: run?.error_code === DESIGN_MISSING ? String(run.error ?? "") : null,
    // A run that was never leased has simply not captured anything yet; one
    // that ran without a context snapshot predates capture. Never fall back to
    // live project state.
    contextState: context
      ? "captured"
      : run?.id == null
        ? "none"
        : status === "queued" || status === "pending_approval"
          ? "pending"
          : "missing",
  };
}

/** The pinned design recorded as supplied to a run, from its context snapshot; null when it had none. */
export function runSuppliedDesign(run: Row | null | undefined): SuppliedDesign | null {
  const design = parseJson<RunContextSnapshot>(run?.context_snapshot)?.design;
  if (!design?.versionId) return null;
  return { reviewId: design.reviewId, versionId: design.versionId, version: design.version, title: design.title };
}

/** A jsonb column as its read model; malformed or absent values are absent, never guessed. */
function parseJson<T>(value: unknown): T | null {
  if (value == null) return null;
  if (typeof value === "string") {
    try {
      return JSON.parse(value) as T;
    } catch {
      return null;
    }
  }
  return typeof value === "object" ? (value as T) : null;
}
