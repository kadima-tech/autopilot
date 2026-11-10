import {
  PROJECT_NOTE_EXCERPT_LENGTH,
  type NoteRoutingBasis,
  type NoteRoutingInfo,
  type ProjectNoteStatus,
  type ProjectNoteSummary,
  type ProjectNoteTransfer,
  type ProjectNoteView,
  type ProjectTaskOriginNote,
  type ProjectTaskStatus,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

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

function noteRouting(row: Row): NoteRoutingInfo | null {
  const basis = row.route_basis;
  if (basis !== "shorthand" && basis !== "content" && basis !== "manual") return null;
  return {
    basis: basis as NoteRoutingBasis,
    confidence: Number(row.route_confidence ?? 0),
    shorthand: row.route_shorthand == null ? null : String(row.route_shorthand),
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
    capturedVia:
      row.captured_via === "global-capture" || row.captured_via === "project-notes"
        ? row.captured_via
        : null,
    routing: noteRouting(row),
    transfers: [],
  };
}

function mapTransfer(row: Row): ProjectNoteTransfer {
  return {
    id: String(row.id),
    fromProjectId: String(row.from_project_id),
    fromProjectName: row.from_project_name == null ? null : String(row.from_project_name),
    toProjectId: String(row.to_project_id),
    toProjectName: row.to_project_name == null ? null : String(row.to_project_name),
    movedAt: toIso(row.moved_at) ?? new Date().toISOString(),
    movedBy: String(row.moved_by ?? "local-user"),
    noteRevision: Number(row.note_revision ?? 1),
  };
}

/** Newest-last transfer provenance for one note. */
export async function listProjectNoteTransfers(
  db: Db,
  noteId: string,
): Promise<ProjectNoteTransfer[]> {
  const rows = await db.rows<Row>(
    `select t.*, fp.name as from_project_name, tp.name as to_project_name
       from project_note_transfers t
       left join projects fp on fp.id = t.from_project_id
       left join projects tp on tp.id = t.to_project_id
      where t.note_id = $1
      order by t.moved_at asc, t.id asc`,
    [noteId],
  );
  return rows.map(mapTransfer);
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
  const view = mapProjectNoteView(row);
  view.transfers = await listProjectNoteTransfers(db, noteId);
  return view;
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

export interface TransferProjectNoteInput {
  noteId: string;
  fromProjectId: string;
  targetProjectId: string;
  expectedRevision?: number | null;
  actorId?: string;
}

export type TransferProjectNoteResult =
  | { ok: true; note: ProjectNoteView; fromProjectId: string; targetProjectId: string }
  | { ok: false; error: string };

/**
 * Move one note to another project in a single transaction.
 *
 * `project_id` is the note's only ownership link, so updating it is what makes
 * the source project stop listing the note and the target start listing it.
 * Body, author and capture time are untouched; the revision advances and the
 * move is appended to `project_note_transfers` for both histories. A promoted
 * note is rejected because its ticket and origin link belong to one project.
 */
export async function transferProjectNote(
  db: Db,
  input: TransferProjectNoteInput,
): Promise<TransferProjectNoteResult> {
  const actorId = input.actorId ?? "local-user";
  if (input.fromProjectId === input.targetProjectId) {
    return { ok: false, error: "The note is already in that project." };
  }
  let transferId: string | null = null;
  const result = await db.tx(async (tx) => {
    const note = await tx.one<Row>(
      `select * from project_notes where id = $1 and project_id = $2 for update`,
      [input.noteId, input.fromProjectId],
    );
    if (!note) return { ok: false, error: "Unknown note" } as const;
    if (String(note.status) === "promoted") {
      return {
        ok: false,
        error: "A promoted note cannot move: its ticket belongs to this project.",
      } as const;
    }
    const revision = Number(note.revision ?? 1);
    if (input.expectedRevision != null && input.expectedRevision !== revision) {
      return {
        ok: false,
        error: "This note changed in another window. Reload it before moving it.",
      } as const;
    }
    const target = await tx.one<Row>(`select id from projects where id = $1`, [
      input.targetProjectId,
    ]);
    if (!target) return { ok: false, error: "Unknown destination project" } as const;

    transferId = newId("pntr");
    const nextRevision = revision + 1;
    const updated = await tx.rows<Row>(
      `update project_notes
          set project_id = $3,
              revision = $4,
              updated_by = $5,
              updated_at = now()
        where id = $1 and project_id = $2 and revision = $6
        returning id`,
      [input.noteId, input.fromProjectId, input.targetProjectId, nextRevision, actorId, revision],
    );
    if (updated.length === 0) {
      return {
        ok: false,
        error: "This note changed in another window. Reload it before moving it.",
      } as const;
    }
    await tx.rows(
      `insert into project_note_transfers
         (id, note_id, from_project_id, to_project_id, moved_by, note_revision)
       values ($1,$2,$3,$4,$5,$6)`,
      [transferId, input.noteId, input.fromProjectId, input.targetProjectId, actorId, nextRevision],
    );
    // A capture keeps pointing at its note; its destination must follow the
    // note so the global capture list does not claim the old project.
    await tx.rows(
      `update note_captures
          set project_id = $2, updated_at = now()
        where project_note_id = $1`,
      [input.noteId, input.targetProjectId],
    );
    return { ok: true } as const;
  });
  if (!result.ok) return result;
  const note = await getProjectNoteView(db, input.targetProjectId, input.noteId);
  if (!note) return { ok: false, error: "The note moved but could not be read back." };
  return {
    ok: true,
    note,
    fromProjectId: input.fromProjectId,
    targetProjectId: input.targetProjectId,
  };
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
