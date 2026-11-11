import {
  PROJECT_NOTE_EXCERPT_LENGTH,
  type NoteRoutingBasis,
  type ProjectNoteStatus,
  type ProjectNoteSummary,
  type ProjectNoteTicketLink,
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
  return value === "shaping" ||
    value === "promoted" ||
    value === "archived" ||
    value === "dismissed"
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

function createdAt(value: unknown): string {
  return toIso(value) ?? new Date().toISOString();
}

/**
 * Tickets produced by the notes in this project, grouped by note.
 *
 * One query for the whole collection keeps the list from turning into N+1
 * reads and keeps the link table as the single source of the backlink.
 */
export async function loadNoteTicketLinks(
  db: Db,
  projectId: string,
  noteIds: string[],
): Promise<Map<string, ProjectNoteTicketLink[]>> {
  const grouped = new Map<string, ProjectNoteTicketLink[]>();
  if (noteIds.length === 0) return grouped;
  const params: unknown[] = [projectId];
  const placeholders = noteIds.map((id) => {
    params.push(id);
    return `$${params.length}`;
  });
  const rows = await db.rows<Row>(
    `select l.note_id, t.id, t.title, t.status
       from project_note_tickets l
       join project_tasks t on t.id = l.task_id and t.project_id = l.project_id
      where l.project_id = $1 and l.note_id in (${placeholders.join(", ")})
      order by l.created_at asc, t.id asc`,
    params,
  );
  for (const row of rows) {
    const noteId = String(row.note_id);
    const list = grouped.get(noteId) ?? [];
    list.push({
      id: String(row.id),
      title: String(row.title ?? ""),
      status: String(row.status ?? "backlog") as ProjectTaskStatus,
    });
    grouped.set(noteId, list);
  }
  return grouped;
}

function promotedTask(
  row: Row,
  links: ProjectNoteTicketLink[],
): ProjectNoteSummary["promotedTask"] {
  const linked = links[0];
  if (linked) return { id: linked.id, title: linked.title, status: linked.status };
  // Defensive fallback for rows written before the link table was backfilled.
  if (!row.promoted_task_id) return null;
  return {
    id: String(row.promoted_task_id),
    title: row.promoted_task_title == null ? "" : String(row.promoted_task_title),
    status: String(row.promoted_task_status ?? "backlog") as ProjectTaskStatus,
  };
}

export function mapProjectNoteSummary(
  row: Row,
  links: ProjectNoteTicketLink[] = [],
): ProjectNoteSummary {
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    title: String(row.title ?? ""),
    excerpt: projectNoteExcerpt(String(row.body ?? "")),
    status: noteStatus(row.status),
    promotedTask: promotedTask(row, links),
    producedTickets: links,
    revision: Number(row.revision ?? 1),
    createdAt: createdAt(row.created_at),
    updatedAt: createdAt(row.updated_at),
    promotedAt: toIso(row.promoted_at),
    archivedAt: toIso(row.archived_at),
    dismissedAt: toIso(row.dismissed_at),
    dismissedReason: row.dismissed_reason == null ? null : String(row.dismissed_reason),
  };
}

export function mapProjectNoteView(
  row: Row,
  links: ProjectNoteTicketLink[] = [],
): ProjectNoteView {
  return {
    ...mapProjectNoteSummary(row, links),
    body: String(row.body ?? ""),
    archivedFrom:
      row.archived_from === "raw" || row.archived_from === "shaping" ? row.archived_from : null,
    dismissedFrom:
      row.dismissed_from === "raw" || row.dismissed_from === "shaping"
        ? row.dismissed_from
        : null,
    createdBy: String(row.created_by ?? "local-user"),
    updatedBy: String(row.updated_by ?? "local-user"),
    capturedVia:
      row.captured_via === "global-capture" ||
      row.captured_via === "project-notes" ||
      row.captured_via === "pm-chat" ||
      row.captured_via === "breakout" ||
      row.captured_via === "mcp"
        ? row.captured_via
        : null,
    routing:
      row.route_basis === "shorthand" ||
      row.route_basis === "content" ||
      row.route_basis === "manual"
        ? {
            basis: row.route_basis as NoteRoutingBasis,
            confidence: Number(row.route_confidence ?? 0),
            shorthand: row.route_shorthand == null ? null : String(row.route_shorthand),
          }
        : null,
    transfers: [],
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
  if (!row) return null;
  const links = await loadNoteTicketLinks(db, projectId, [noteId]);
  return mapProjectNoteView(row, links.get(noteId) ?? []);
}

export interface ListProjectNotesOptions {
  /** Lifecycle filter; omitted means every status that the archive flag allows. */
  status?: ProjectNoteStatus;
  /** Case-insensitive title/body search, scoped to the project. */
  query?: string;
  includeArchived?: boolean;
  /** Dismissed notes are hidden from the ordinary collection unless asked for. */
  includeDismissed?: boolean;
}

/**
 * The collection read model. It never crosses a project boundary.
 *
 * A dismissed note is soft-hidden like an archived note: the ordinary notes
 * UI and refinement scope do not show it, but a status filter or the
 * recoverable filter still finds it.
 */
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
  } else {
    if (!options.includeArchived) where.push(`n.status <> 'archived'`);
    if (!options.includeDismissed) where.push(`n.status <> 'dismissed'`);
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
  const links = await loadNoteTicketLinks(
    db,
    projectId,
    rows.map((row) => String(row.id)),
  );
  return rows.map((row) => mapProjectNoteSummary(row, links.get(String(row.id)) ?? []));
}

/**
 * The ticket detail's sole origin field; absent for ordinary tickets.
 *
 * The link table is authoritative, with the legacy pointer kept as a fallback
 * for a row that predates the backfill.
 */
export async function getProjectTaskOriginNote(
  db: Db,
  taskId: string,
  projectId: string,
): Promise<ProjectTaskOriginNote | null> {
  const linked = await db.one<Row>(
    `select n.id, n.title, n.status
       from project_note_tickets l
       join project_notes n on n.id = l.note_id and n.project_id = l.project_id
      where l.task_id = $1 and l.project_id = $2`,
    [taskId, projectId],
  );
  if (linked) {
    return {
      id: String(linked.id),
      title: String(linked.title ?? ""),
      status: noteStatus(linked.status),
    };
  }
  const legacy = await db.one<Row>(
    `select id, title, status from project_notes
      where promoted_task_id = $1 and project_id = $2`,
    [taskId, projectId],
  );
  if (!legacy) return null;
  return {
    id: String(legacy.id),
    title: String(legacy.title ?? ""),
    status: noteStatus(legacy.status),
  };
}

/**
 * Restore the "promoted implies a link" invariant after an unusual delete.
 *
 * Promotion archives the note, so an archived note with `archived_from = null`
 * and `promoted_at` recorded is a promotion record. If every ticket it
 * produced is gone, the note returns to shaping instead of becoming an
 * unrecoverable archived shell. Manually archived notes keep `archived_from`,
 * so they are never touched. The operation is idempotent.
 */
export async function repairPromotedNotes(db: Db): Promise<number> {
  const repaired = await db.rows<Row>(
    `update project_notes n
        set status = 'shaping',
            promoted_task_id = null,
            promoted_at = null,
            archived_at = null,
            archived_from = null,
            revision = revision + 1,
            updated_at = now()
      where (
        (n.status = 'promoted' and n.promoted_task_id is null)
        or (
          n.status = 'archived'
          and n.archived_from is null
          and n.promoted_at is not null
          and not exists (select 1 from project_note_tickets l where l.note_id = n.id)
        )
      )
      returning n.id`,
  );
  // A note with at least one live link is a promotion record even if a crash
  // left its status behind. Keep the archive flags consistent.
  await db.rows(
    `update project_notes n
        set status = 'archived',
            promoted_at = coalesce(n.promoted_at, now()),
            archived_at = coalesce(n.archived_at, n.promoted_at, now()),
            archived_from = null
      where n.status in ('raw','shaping','promoted')
        and exists (select 1 from project_note_tickets l where l.note_id = n.id)`,
  );
  return repaired.length;
}
