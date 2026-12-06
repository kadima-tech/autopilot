import {
  type NoteRefinementItem,
  type NoteRefinementProposal,
  type NoteRefinementSession,
  type RefinementDraftRevision,
  type ProjectNoteView,
  type ProjectTaskStatus,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";
import {
  getProjectNoteView,
  listProjectNoteViews,
  loadNoteTicketLinks,
} from "./project-notes";

type Row = Record<string, any>;

export interface RefinementRelatedTicket {
  id: string;
  title: string;
  status: ProjectTaskStatus;
  kind: "feature" | "design";
  /** True once this feature has a Needs design flag (and its linked ticket). */
  needsDesign: boolean;
  externalIdentifier: string | null;
  source: "linked" | "related";
}

export interface RefinementScopedContext {
  session: NoteRefinementSession;
  notes: ProjectNoteView[];
  relatedTickets: Array<RefinementRelatedTicket & { noteId: string }>;
  conventions: string;
}

function jsonList(value: unknown): string[] {
  const parsed = typeof value === "string" ? JSON.parse(value) : value;
  return Array.isArray(parsed) ? parsed.map(String) : [];
}

function sessionStatus(value: unknown): NoteRefinementSession["status"] {
  return value === "completed" ? "completed" : "open";
}

function itemState(value: unknown): NoteRefinementItem["state"] {
  return value === "dismissed" || value === "promoted" ? value : "proposed";
}

/** Which notes a refinement run covers. */
export async function scopeNotesForRefinement(
  db: Db,
  projectId: string,
  noteIds?: string[],
): Promise<ProjectNoteView[]> {
  if (noteIds && noteIds.length > 0) {
    const unique = [...new Set(noteIds)];
    const notes = await Promise.all(unique.map((id) => getProjectNoteView(db, projectId, id)));
    const missing = unique.filter((_, index) => !notes[index]);
    if (missing.length > 0) {
      throw new Error(`Unknown note for this project: ${missing.join(", ")}`);
    }
    return notes as ProjectNoteView[];
  }
  const unrefined = [
    ...(await listProjectNoteViews(db, projectId, { status: "raw" })),
    ...(await listProjectNoteViews(db, projectId, { status: "shaping" })),
  ].slice(0, 12);
  const views = await Promise.all(
    unrefined.map((note) => getProjectNoteView(db, projectId, note.id)),
  );
  return views.filter((note): note is ProjectNoteView => Boolean(note));
}

/**
 * The read model for every refinement session in one PM conversation.
 *
 * Proposals are read from planning_actions by `sessionId`; the session tables
 * only carry scope and per-note state. This is what makes the surface survive a
 * reload without a parallel proposal store.
 */
export async function listRefinementSessions(
  db: Db,
  projectId: string,
  conversationId: string,
): Promise<NoteRefinementSession[]> {
  const sessions = await db.rows<Row>(
    `select * from note_refinement_sessions
      where project_id = $1 and conversation_id = $2
      order by created_at desc, id desc`,
    [projectId, conversationId],
  );
  if (sessions.length === 0) return [];
  const sessionIds = sessions.map((row) => String(row.id));
  const placeholders = sessionIds.map((_, index) => `$${index + 1}`).join(", ");
  const items = await db.rows<Row>(
    `select i.*, n.title, n.status as note_status
       from note_refinement_items i
       join project_notes n on n.id = i.note_id
      where i.session_id in (${placeholders})
      order by i.created_at asc, i.id asc`,
    sessionIds,
  );
  const actions = await db.rows<Row>(
    `select a.id, a.action, a.status, a.result
       from planning_actions a
      where a.conversation_id = $1
        and a.action->>'kind' = 'refine_note'
        and a.action->>'sessionId' in (${sessionIds.map((_, index) => `$${index + 2}`).join(", ")})
      order by a.created_at asc, a.id asc`,
    [conversationId, ...sessionIds],
  );
  const revisionRows = await db.rows<Row>(
    `select * from note_refinement_revisions
      where session_id in (${sessionIds.map((_, index) => `$${index + 1}`).join(", ")})
      order by created_at asc, id asc`,
    sessionIds,
  );
  const revisions = new Map<string, RefinementDraftRevision[]>();
  for (const row of revisionRows) {
    const list = revisions.get(String(row.action_id)) ?? [];
    list.push({
      kind: String(row.kind) as RefinementDraftRevision["kind"],
      reason: String(row.reason ?? ""),
      fields: jsonList(row.fields),
      relatedActionIds: jsonList(row.related_action_ids),
      createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    });
    revisions.set(String(row.action_id), list);
  }
  const noteIds = [...new Set(items.map((row) => String(row.note_id)))];
  const links = await loadNoteTicketLinks(db, projectId, noteIds);

  const proposals = new Map<string, NoteRefinementProposal[]>();
  for (const row of actions) {
    const action = typeof row.action === "string" ? JSON.parse(row.action) : row.action;
    const key = `${action.sessionId}:${action.noteId}`;
    const list = proposals.get(key) ?? [];
    const result = row.result
      ? typeof row.result === "string"
        ? JSON.parse(row.result)
        : row.result
      : null;
    list.push({
      actionId: String(row.id),
      intent: action.intent === "update" ? "update" : "create",
      title: String(action.title ?? ""),
      status: row.status,
      taskId:
        typeof result?.taskId === "string"
          ? result.taskId
          : typeof action.targetTaskId === "string"
            ? action.targetTaskId
            : null,
      revisions: revisions.get(String(row.id)) ?? [],
    });
    proposals.set(key, list);
  }

  const bySession = new Map<string, NoteRefinementItem[]>();
  for (const row of items) {
    const sessionId = String(row.session_id);
    const noteId = String(row.note_id);
    const list = bySession.get(sessionId) ?? [];
    list.push({
      noteId,
      title: String(row.title ?? ""),
      noteStatus: String(row.note_status ?? "raw") as ProjectNoteView["status"],
      state: itemState(row.state),
      reason: String(row.reason ?? ""),
      producedTickets: links.get(noteId) ?? [],
      proposals: proposals.get(`${sessionId}:${noteId}`) ?? [],
    });
    bySession.set(sessionId, list);
  }

  return sessions.map((row) => ({
    id: String(row.id),
    projectId: String(row.project_id),
    conversationId: String(row.conversation_id),
    status: sessionStatus(row.status),
    notes: bySession.get(String(row.id)) ?? [],
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
  }));
}

export async function getRefinementSession(
  db: Db,
  projectId: string,
  conversationId: string,
  sessionId: string,
): Promise<NoteRefinementSession | null> {
  const sessions = await listRefinementSessions(db, projectId, conversationId);
  return sessions.find((session) => session.id === sessionId) ?? null;
}

/** Where a live refinement session currently lives, and which notes it holds. */
export interface OpenRefinement {
  id: string;
  conversationId: string;
  conversationKind: "pm" | "breakout" | "mcp";
  noteIds: string[];
}

/**
 * Live sessions that already cover any of `noteIds`.
 *
 * A note may be in only one open session at a time. The caller uses this to
 * hand an existing inline session to a working session instead of opening a
 * second one for the same notes.
 */
export async function openRefinementsForNotes(
  db: Db,
  projectId: string,
  noteIds: string[],
): Promise<OpenRefinement[]> {
  const ids = [...new Set(noteIds)];
  if (ids.length === 0) return [];
  const rows = await db.rows<Row>(
    `select s.id, s.conversation_id, c.kind,
            array_agg(distinct i.note_id order by i.note_id) as note_ids
       from note_refinement_sessions s
       join note_refinement_items i on i.session_id = s.id
       join planning_conversations c on c.id = s.conversation_id
      where s.project_id = $1 and s.status = 'open' and i.note_id = any($2::text[])
      group by s.id, s.conversation_id, c.kind, s.created_at
      order by s.created_at asc, s.id asc`,
    [projectId, ids],
  );
  return rows.map((row) => ({
    id: String(row.id),
    conversationId: String(row.conversation_id),
    conversationKind:
      row.kind === "breakout" ? "breakout" : row.kind === "mcp" ? "mcp" : "pm",
    noteIds: jsonList(row.note_ids),
  }));
}

/** Load one session by id from its owning conversation. */
export async function getRefinementSessionById(
  db: Db,
  projectId: string,
  sessionId: string,
): Promise<NoteRefinementSession | null> {
  const row = await db.one<Row>(
    `select conversation_id from note_refinement_sessions where id = $1 and project_id = $2`,
    [sessionId, projectId],
  );
  if (!row) return null;
  return getRefinementSession(db, projectId, String(row.conversation_id), sessionId);
}

/** Persist the notes that are in scope before the PM proposes anything. */
export async function createRefinementSession(
  db: Db,
  input: { projectId: string; conversationId: string; noteIds: string[] },
): Promise<NoteRefinementSession> {
  if (input.noteIds.length === 0) throw new Error("A refinement session needs at least one note.");
  const sessionId = newId("nref");
  await db.tx(async (tx) => {
    await tx.rows(
      `insert into note_refinement_sessions(id, project_id, conversation_id)
       values ($1,$2,$3)`,
      [sessionId, input.projectId, input.conversationId],
    );
    for (const noteId of new Set(input.noteIds)) {
      await tx.rows(
        `insert into note_refinement_items(id, session_id, note_id, state)
         values ($1,$2,$3,'proposed')
         on conflict (session_id, note_id) do nothing`,
        [newId("nitem"), sessionId, noteId],
      );
    }
  });
  const session = await getRefinementSession(db, input.projectId, input.conversationId, sessionId);
  if (!session) throw new Error("The refinement session could not be read back.");
  return session;
}

/** Record what the discussion did to one draft, so the session can show it. */
export async function recordDraftRevision(
  db: Db,
  input: {
    sessionId: string;
    actionId: string;
    kind: RefinementDraftRevision["kind"];
    reason: string;
    fields?: string[];
    relatedActionIds?: string[];
  },
): Promise<void> {
  await db.rows(
    `insert into note_refinement_revisions(id, session_id, action_id, kind, reason, fields, related_action_ids)
     values ($1,$2,$3,$4,$5,$6::jsonb,$7::jsonb)`,
    [
      newId("nrev"),
      input.sessionId,
      input.actionId,
      input.kind,
      input.reason,
      JSON.stringify(input.fields ?? []),
      JSON.stringify(input.relatedActionIds ?? []),
    ],
  );
}

/** Mark every open session item for a note as promoted after a ticket is created. */
export async function markNotePromotedInRefinements(db: Db, noteId: string): Promise<void> {
  await db.rows(
    `update note_refinement_items
        set state = 'promoted', reason = '', updated_at = now()
      where note_id = $1 and state <> 'dismissed'`,
    [noteId],
  );
}

/**
 * Dismiss one note from a refinement session.
 *
 * The note itself is soft-hidden (`dismissed`) so it leaves the normal notes UI
 * and every refinement scope, but it keeps its body and is recoverable. The
 * reason is stored on both the session item and the note. No ticket is created.
 */
export async function dismissNoteInRefinement(
  db: Db,
  input: { projectId: string; conversationId: string; sessionId: string; noteId: string; reason: string },
): Promise<{ note: ProjectNoteView; session: NoteRefinementSession }> {
  const reason = input.reason.trim();
  if (!reason) throw new Error("A dismissal needs a reason.");
  await db.tx(async (tx) => {
    const session = await tx.one<Row>(
      `select id from note_refinement_sessions
        where id = $1 and project_id = $2 and conversation_id = $3`,
      [input.sessionId, input.projectId, input.conversationId],
    );
    if (!session) throw new Error("Unknown refinement session");
    const item = await tx.one<Row>(
      `select id from note_refinement_items where session_id = $1 and note_id = $2`,
      [input.sessionId, input.noteId],
    );
    if (!item) throw new Error("This note is not part of the refinement session.");
    const note = await tx.one<Row>(
      `select * from project_notes where id = $1 and project_id = $2 for update`,
      [input.noteId, input.projectId],
    );
    if (!note) throw new Error("Unknown note");
    const status = String(note.status);
    if (status === "dismissed") {
      await tx.rows(
        `update note_refinement_items set reason = $3, updated_at = now()
          where session_id = $1 and note_id = $2`,
        [input.sessionId, input.noteId, reason],
      );
      return;
    }
    if (status !== "raw" && status !== "shaping") {
      throw new Error("Only an unrefined note can be dismissed from a refinement session.");
    }
    await tx.rows(
      `update note_refinement_items
          set state = 'dismissed', reason = $2, updated_at = now()
        where note_id = $1 and state <> 'promoted'`,
      [input.noteId, reason],
    );
    await tx.rows(
      `update project_notes
          set status = 'dismissed', dismissed_from = $3, dismissed_at = now(),
              dismissed_reason = $4, revision = revision + 1, updated_at = now()
        where id = $1 and project_id = $2 and status in ('raw','shaping')`,
      [input.noteId, input.projectId, status, reason],
    );
  });
  const [note, session] = await Promise.all([
    getProjectNoteView(db, input.projectId, input.noteId),
    getRefinementSession(db, input.projectId, input.conversationId, input.sessionId),
  ]);
  if (!note || !session) throw new Error("The dismissed note could not be read back.");
  return { note, session };
}

/** Return a session item to proposed after a rejected proposal. */
export async function refreshRefinementSessionState(
  db: Db,
  sessionId: string,
): Promise<void> {
  const pending = await db.one<Row>(
    `select count(*)::int as n from planning_actions
      where status = 'pending' and action->>'kind' = 'refine_note' and action->>'sessionId' = $1`,
    [sessionId],
  );
  const items = await db.rows<Row>(
    `select state from note_refinement_items where session_id = $1`,
    [sessionId],
  );
  const settled = items.every((row) => row.state === "dismissed" || row.state === "promoted");
  await db.rows(
    `update note_refinement_sessions
        set status = $2, updated_at = now()
      where id = $1`,
    [sessionId, Number(pending?.n ?? 0) === 0 && settled ? "completed" : "open"],
  );
}

/**
 * Close every session in `conversationId` whose refinement is complete, as a
 * finished run leaves its workstream done. Called when a turn there ends, so
 * a session a reply reopened closes again once the discussion settles.
 */
export async function closeCompletedRefinementSessions(db: Db, conversationId: string): Promise<void> {
  const open = await db.rows<Row>(
    `select id from note_refinement_sessions where conversation_id = $1 and status = 'open'`,
    [conversationId],
  );
  for (const row of open) await refreshRefinementSessionState(db, String(row.id));
}

/**
 * Reopen the closed sessions in `conversationId`, as a follow-up message
 * reopens a finished workstream. A note stays in one open session at a time,
 * so a session whose note another open session now holds stays closed.
 * Returns the reopened session ids.
 */
export async function reopenRefinementSessions(db: Db, conversationId: string): Promise<string[]> {
  const rows = await db.rows<Row>(
    `update note_refinement_sessions s
        set status = 'open', updated_at = now()
      where s.conversation_id = $1 and s.status = 'completed'
        and not exists (
          select 1
            from note_refinement_items mine
            join note_refinement_items other on other.note_id = mine.note_id and other.session_id <> mine.session_id
            join note_refinement_sessions live on live.id = other.session_id and live.status = 'open'
           where mine.session_id = s.id)
      returning s.id`,
    [conversationId],
  );
  return rows.map((row) => String(row.id));
}

function tokens(value: string): Set<string> {
  return new Set(
    value
      .toLowerCase()
      .split(/[^a-z0-9]+/)
      .filter((token) => token.length >= 4 && !["this", "that", "with", "from", "into", "should", "would", "when", "then"].includes(token)),
  );
}

/**
 * The automatic scoped read the PM gets before proposing.
 *
 * It includes the named notes (with bodies), the tickets they already produced,
 * related open tickets, and the project's planning conventions. The user never
 * has to restate project context.
 */
export async function loadRefinementContext(
  db: Db,
  projectId: string,
  session: NoteRefinementSession,
  conventions: string,
): Promise<RefinementScopedContext> {
  const notes = (
    await Promise.all(
      session.notes.map((item) => getProjectNoteView(db, projectId, item.noteId)),
    )
  ).filter((note): note is ProjectNoteView => Boolean(note));
  const links = await loadNoteTicketLinks(
    db,
    projectId,
    notes.map((note) => note.id),
  );
  const openTasks = await db.rows<Row>(
    `select id, title, status, objective, external_identifier, kind, needs_design
       from project_tasks
      where project_id = $1 and status not in ('done','cancelled')
      order by updated_at desc, id asc
      limit 300`,
    [projectId],
  );
  const linkedIds = new Set(
    [...links.values()].flat().map((ticket) => ticket.id),
  );
  const linkedMeta = new Map<string, Row>();
  if (linkedIds.size > 0) {
    const ids = [...linkedIds];
    const rows = await db.rows<Row>(
      `select id, kind, needs_design from project_tasks
        where project_id = $1 and id in (${ids.map((_, index) => `$${index + 2}`).join(", ")})`,
      [projectId, ...ids],
    );
    for (const row of rows) linkedMeta.set(String(row.id), row);
  }
  const relatedTickets: Array<RefinementRelatedTicket & { noteId: string }> = [];
  for (const note of notes) {
    for (const ticket of links.get(note.id) ?? []) {
      const meta = linkedMeta.get(ticket.id);
      relatedTickets.push({
        id: ticket.id,
        title: ticket.title,
        status: ticket.status,
        kind: String(meta?.kind ?? "feature") === "design" ? "design" : "feature",
        needsDesign: meta?.needs_design === true,
        externalIdentifier: null,
        source: "linked",
        noteId: note.id,
      });
    }
    const noteTokens = tokens(`${note.title} ${note.body}`);
    const ranked = openTasks
      .filter((task) => !linkedIds.has(String(task.id)))
      .map((task) => {
        const haystack = tokens(`${task.title} ${task.objective ?? ""}`);
        let score = 0;
        for (const token of noteTokens) if (haystack.has(token)) score += 1;
        return { task, score };
      })
      .filter((entry) => entry.score > 0)
      .sort((a, b) => b.score - a.score)
      .slice(0, 8);
    for (const { task } of ranked) {
      relatedTickets.push({
        id: String(task.id),
        title: String(task.title ?? ""),
        status: String(task.status ?? "backlog") as ProjectTaskStatus,
        kind: String(task.kind ?? "feature") === "design" ? "design" : "feature",
        needsDesign: task.needs_design === true,
        externalIdentifier:
          task.external_identifier == null ? null : String(task.external_identifier),
        source: "related",
        noteId: note.id,
      });
    }
  }
  return { session, notes, relatedTickets, conventions };
}
