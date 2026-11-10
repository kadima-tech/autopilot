import type { ProjectNoteTransfer, ProjectNoteView } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";
import { getProjectNoteView } from "./project-notes";

type Row = Record<string, any>;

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

/** The note view plus its project-move provenance. */
export async function getProjectNoteViewWithTransfers(
  db: Db,
  projectId: string,
  noteId: string,
): Promise<ProjectNoteView | null> {
  const view = await getProjectNoteView(db, projectId, noteId);
  if (!view) return null;
  view.transfers = await listProjectNoteTransfers(db, noteId);
  return view;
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
    const linked = await tx.one<Row>(
      `select id from project_note_tickets where note_id = $1 limit 1`,
      [input.noteId],
    );
    if (linked) {
      return {
        ok: false,
        error: "A promoted note linked to a ticket cannot move: its ticket belongs to this project.",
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

    const transferId = newId("pntr");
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
  const note = await getProjectNoteViewWithTransfers(db, input.targetProjectId, input.noteId);
  if (!note) return { ok: false, error: "The note moved but could not be read back." };
  return {
    ok: true,
    note,
    fromProjectId: input.fromProjectId,
    targetProjectId: input.targetProjectId,
  };
}
