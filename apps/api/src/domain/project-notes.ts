import {
  PROJECT_NOTE_EXCERPT_LENGTH,
  type ProjectNoteStatus,
  type ProjectNoteSummary,
  type ProjectNoteView,
  type ProjectTaskOriginNote,
  type ProjectTaskStatus,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";

type Row = Record<string, any>;

/**
 * The origin join is deliberately project-matched.
 *
 * A corrupted pointer that crossed projects must not render as a live origin,
 * so the ticket side joins the note with the same project id.
 */
const NOTE_SELECT = `select n.*,
       t.title as promoted_task_title,
       t.status as promoted_task_status
  from project_notes n
  left join project_tasks t
    on t.id = n.promoted_task_id and t.project_id = n.project_id`;

function noteStatus(value: unknown): ProjectNoteStatus {
  return value === "shaping" || value === "promoted" || value === "archived"
    ? value
    : "raw";
}

/** Collapse Markdown-ish text into one readable line without shipping the body. */
export function projectNoteExcerpt(body: string, max = PROJECT_NOTE_EXCERPT_LENGTH): string {
  const plain = String(body ?? "")
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/^[ \t]*#{1,6}[ \t]+/gm, "")
    .replace(/^[ \t]*>[ \t]?/gm, "")
    .replace(/^[ \t]*([-*+]|\d+[.)])[ \t]+/gm, "")
    .replace(/[*_~]/g, "")
    .replace(/\s+/g, " ")
    .trim();
  if (plain.length <= max) return plain;
  return `${plain.slice(0, Math.max(0, max - 1)).trimEnd()}…`;
}

function promotedTask(row: Row): ProjectNoteSummary["promotedTask"] {
  if (!row.promoted_task_id) return null;
  return {
    id: String(row.promoted_task_id),
    title: row.promoted_task_title == null ? "" : String(row.promoted_task_title),
    status: String(row.promoted_task_status ?? "backlog") as ProjectTaskStatus,
  };
}

export function mapProjectNoteSummary(row: Row): ProjectNoteSummary {
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    title: String(row.title ?? ""),
    excerpt: projectNoteExcerpt(String(row.body ?? "")),
    status: noteStatus(row.status),
    promotedTask: promotedTask(row),
    revision: Number(row.revision ?? 1),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
    promotedAt: toIso(row.promoted_at),
    archivedAt: toIso(row.archived_at),
  };
}

export function mapProjectNoteView(row: Row): ProjectNoteView {
  return {
    ...mapProjectNoteSummary(row),
    body: String(row.body ?? ""),
    archivedFrom:
      row.archived_from === "raw" || row.archived_from === "shaping" ? row.archived_from : null,
    createdBy: String(row.created_by ?? "local-user"),
    updatedBy: String(row.updated_by ?? "local-user"),
  };
}

/** One note scoped to its project; an id from another project is a miss. */
export async function getProjectNoteView(
  db: Db,
  projectId: string,
  noteId: string,
): Promise<ProjectNoteView | null> {
  const row = await db.one<Row>(
    `${NOTE_SELECT} where n.project_id = $1 and n.id = $2`,
    [projectId, noteId],
  );
  return row ? mapProjectNoteView(row) : null;
}

export interface ListProjectNotesOptions {
  /** Lifecycle filter; omitted means every status that the archive flag allows. */
  status?: ProjectNoteStatus;
  /** Case-insensitive title/body search, scoped to the project. */
  query?: string;
  includeArchived?: boolean;
}

/** The collection read model. It never crosses a project boundary. */
export async function listProjectNoteViews(
  db: Db,
  projectId: string,
  options: ListProjectNotesOptions = {},
): Promise<ProjectNoteSummary[]> {
  const params: unknown[] = [projectId];
  const where = [`n.project_id = $1`];
  if (options.status) {
    params.push(options.status);
    where.push(`n.status = $${params.length}`);
  } else if (!options.includeArchived) {
    where.push(`n.status <> 'archived'`);
  }
  const query = options.query?.trim();
  if (query) {
    params.push(`%${query}%`);
    where.push(`(n.title ilike $${params.length} or n.body ilike $${params.length})`);
  }
  const rows = await db.rows<Row>(
    `${NOTE_SELECT}
      where ${where.join(" and ")}
      order by n.updated_at desc, n.id asc`,
    params,
  );
  return rows.map(mapProjectNoteSummary);
}

/** The ticket detail's sole origin field; absent for ordinary tickets. */
export async function getProjectTaskOriginNote(
  db: Db,
  taskId: string,
  projectId: string,
): Promise<ProjectTaskOriginNote | null> {
  const row = await db.one<Row>(
    `select id, title, status from project_notes
      where promoted_task_id = $1 and project_id = $2`,
    [taskId, projectId],
  );
  if (!row) return null;
  return { id: String(row.id), title: String(row.title ?? ""), status: noteStatus(row.status) };
}

/**
 * Restore the "promoted implies a pointer" invariant after an unusual delete.
 *
 * The ordinary ticket delete command clears the pointer in its transaction.
 * This boot-time repair is the defensive fallback for a project cascade or a
 * row written by an older build. It only touches an invalid row and is
 * idempotent.
 */
export async function repairPromotedNotes(db: Db): Promise<number> {
  const rows = await db.rows<Row>(
    `update project_notes
        set status = 'shaping',
            promoted_task_id = null,
            promoted_at = null,
            revision = revision + 1,
            updated_at = now()
      where status = 'promoted' and promoted_task_id is null
      returning id`,
  );
  return rows.length;
}
