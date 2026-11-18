import { createHash } from "node:crypto";
import type { RunTaskSnapshot, WorkstreamTaskSnapshot } from "@autopilot/contracts";
import type { Db } from "../db";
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
    attachments: Array<{ id: string; name: string; mimeType: string; size: number }>;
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
    attachments: input.attachments.map(({ id, name, mimeType, size }) => ({ id, name, mimeType, size })),
    fingerprint: fingerprint(ticket),
    capturedAt: new Date().toISOString(),
  };
  await db.rows(`update runs set task_snapshot = $2::jsonb where id = $1 and task_snapshot is null`, [
    input.runId,
    JSON.stringify(snapshot),
  ]);
}

/**
 * The ticket the workstream's latest run started from, set against the ticket
 * as it is now. Never substitutes the live ticket for a missing snapshot.
 */
export async function workstreamTaskSnapshot(db: Db, workstreamId: string): Promise<WorkstreamTaskSnapshot> {
  const run = await db.one<Row>(
    `select r.id, r.status, r.task_snapshot, w.project_task_id
       from workstreams w
       left join runs r on r.workstream_id = w.id
      where w.id = $1
      order by r.created_at desc, r.attempt desc limit 1`,
    [workstreamId],
  );
  const stored = run?.task_snapshot;
  const snapshot: RunTaskSnapshot | null = stored
    ? typeof stored === "string"
      ? JSON.parse(stored)
      : (stored as RunTaskSnapshot)
    : null;
  // A deleted ticket clears the workstream's link; the snapshot still names it.
  const taskId = run?.project_task_id == null ? (snapshot?.taskId ?? null) : String(run.project_task_id);
  const current = taskId ? await getProjectTaskView(db, taskId) : null;
  return {
    runId: run?.id == null ? null : String(run.id),
    runStatus: run?.status == null ? null : String(run.status),
    taskId,
    snapshot,
    current: current ? { id: current.id, projectId: current.projectId, title: current.title } : null,
    changed: Boolean(snapshot && (!current || snapshot.fingerprint !== fingerprint(current))),
  };
}
