import { createHash } from "node:crypto";
import {
  MAX_PROJECT_NOTE_BODY,
  MAX_PROJECT_NOTE_TITLE,
  type NoteRouteCandidate,
  type NoteRoutingBasis,
  type ProjectNoteView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "./ids";
import {
  loadRouteProjects,
  matchProjectReference,
  parseNoteShorthands,
  routeNote,
  type RouteProject,
} from "./note-capture";
import { getProjectNoteView } from "./project-notes";
import type { EventStore } from "./store";

type Row = Record<string, any>;

/** One note the PM supplied from a chat instruction. Text is never rewritten. */
export interface PmNoteDraft {
  title?: string;
  body: string;
  /** Per-note destination override; the batch-level fields apply otherwise. */
  projectId?: string;
  project?: string;
}

export interface CreatePmNotesInput {
  conversationId: string;
  /** The conversation's own project; the default destination. */
  conversationProjectId: string;
  /** Stable key for one PM tool call; reused only when the request is retried. */
  requestKey: string;
  notes: PmNoteDraft[];
  /** Optional batch destination, resolved with the shipped routing rules. */
  projectId?: string;
  project?: string;
  /**
   * The breakout conversation that filed these notes, when the call came from
   * a breakout rather than the PM thread. It is provenance only; the note is an
   * ordinary project note from then on.
   */
  sourceConversationId?: string;
  capturedVia?: "pm-chat" | "breakout";
}

export interface PmNoteCreated {
  index: number;
  noteId: string;
  projectId: string;
  projectName: string;
  /** True when an earlier attempt of this request already filed this item. */
  existed: boolean;
  note: ProjectNoteView;
}

export type PmNoteFailureReason = "invalid" | "needs_project" | "unknown_project" | "failed";

export interface PmNoteFailure {
  index: number;
  title: string;
  body: string;
  error: string;
  reason: PmNoteFailureReason;
  candidates: NoteRouteCandidate[];
}

export interface CreatePmNotesResult {
  requestKey: string;
  project: { id: string; name: string };
  created: PmNoteCreated[];
  failed: PmNoteFailure[];
  /** Human-readable confirmation naming every created note and its project. */
  message: string;
}

interface Destination {
  project: RouteProject;
  basis: NoteRoutingBasis | null;
  confidence: number | null;
  shorthand: string | null;
}

interface DestinationError {
  error: string;
  reason: PmNoteFailureReason;
  candidates: NoteRouteCandidate[];
}

type DestinationResult = Destination | DestinationError;

function isDestination(result: DestinationResult): result is Destination {
  return "project" in result;
}

function candidateFromProject(project: RouteProject, reason: string): NoteRouteCandidate {
  return { projectId: project.id, projectName: project.name, score: 1, reason };
}

function candidatesFromProjects(projects: RouteProject[]): NoteRouteCandidate[] {
  return projects.slice(0, 5).map((project) => candidateFromProject(project, "name or alias match"));
}

function resolveProjectId(
  projectId: string,
  byId: Map<string, RouteProject>,
): DestinationResult {
  const project = byId.get(projectId);
  if (!project) {
    return {
      error: `Unknown project “${projectId}”.`,
      reason: "unknown_project",
      candidates: [],
    };
  }
  return { project, basis: "manual", confidence: 1, shorthand: null };
}

function resolveProjectReference(
  reference: string,
  projects: RouteProject[],
): DestinationResult {
  const { project, matches } = matchProjectReference(reference, projects);
  if (project) return { project, basis: "manual", confidence: 1, shorthand: null };
  const candidates = candidatesFromProjects(matches);
  return {
    error:
      matches.length > 1
        ? `“${reference}” matches more than one project: ${matches
            .map((match) => match.name)
            .join(", ")}. Choose one project.`
        : `No project matches “${reference}”. Choose a project.`,
    reason: matches.length > 1 ? "needs_project" : "unknown_project",
    candidates,
  };
}

/**
 * A `#shorthand` is authoritative, exactly as it is in global capture.
 *
 * Only notes that actually carry a shorthand are routed by content; a note
 * without one keeps its default destination instead of being inferred across
 * projects from the conversation.
 */
function resolveShorthand(
  body: string,
  projects: RouteProject[],
  byId: Map<string, RouteProject>,
): DestinationResult | null {
  if (parseNoteShorthands(body).length === 0) return null;
  const decision = routeNote(body, projects);
  if (decision.status === "filed" && decision.projectId) {
    const project = byId.get(decision.projectId);
    if (project) {
      return {
        project,
        basis: "shorthand",
        confidence: decision.confidence,
        shorthand: decision.shorthand,
      };
    }
  }
  return {
    error: decision.reason || "This note's #shorthand did not resolve to one project.",
    reason: "needs_project",
    candidates: decision.candidates,
  };
}

function validateNote(title: string, body: string): string | null {
  if (!title.trim() && !body.trim()) {
    return "Add a title or some text before saving a note.";
  }
  if (title.length > MAX_PROJECT_NOTE_TITLE) {
    return `A note title can be at most ${MAX_PROJECT_NOTE_TITLE} characters.`;
  }
  if (body.length > MAX_PROJECT_NOTE_BODY) {
    return `A note body can be at most ${MAX_PROJECT_NOTE_BODY} characters.`;
  }
  return null;
}

/**
 * One stable key per (conversation, request, item).
 *
 * The key is persisted on the note and protected by a unique partial index, so
 * a retried tool call returns the original note instead of inserting a second
 * one. Reusing the key for a revised request is intentionally treated as a
 * retry; the prompt tells the PM to use a new key when the request changes.
 */
function noteOriginKey(conversationId: string, requestKey: string, index: number): string {
  return `pmnote:${createHash("sha256")
    .update(`${conversationId}\u0000${requestKey}\u0000${index}`)
    .digest("hex")}`;
}

interface StoredPmNote {
  note: ProjectNoteView;
  projectId: string;
  projectName: string;
}

async function findPmNote(db: Db, originKey: string): Promise<StoredPmNote | null> {
  const row = await db.one<Row>(
    `select n.id, n.project_id, p.name as project_name
       from project_notes n
       join projects p on p.id = n.project_id
      where n.origin_key = $1`,
    [originKey],
  );
  if (!row) return null;
  const projectId = String(row.project_id);
  const note = await getProjectNoteView(db, projectId, String(row.id));
  if (!note) return null;
  return {
    note,
    projectId,
    projectName: String(row.project_name ?? ""),
  };
}

async function storePmNote(
  db: Db,
  input: {
    originKey: string;
    projectId: string;
    title: string;
    body: string;
    basis: NoteRoutingBasis | null;
    confidence: number | null;
    shorthand: string | null;
    capturedVia: "pm-chat" | "breakout";
    sourceConversationId: string | null;
  },
): Promise<StoredPmNote & { existed: boolean }> {
  const inserted = await db.rows<Row>(
    `insert into project_notes
       (id, project_id, title, body, status, captured_via, created_by, updated_by,
        route_basis, route_confidence, route_shorthand, origin_key, source_conversation_id)
     values ($1,$2,$3,$4,'raw',$9,'project-manager','project-manager',$5,$6,$7,$8,$10)
     on conflict (origin_key) where origin_key is not null do nothing
     returning id`,
    [
      newId("pnote"),
      input.projectId,
      input.title,
      input.body,
      input.basis,
      input.confidence,
      input.shorthand,
      input.originKey,
      input.capturedVia,
      input.sourceConversationId,
    ],
  );
  const stored = await findPmNote(db, input.originKey);
  if (!stored) throw new Error("The note was written but could not be read back.");
  return { ...stored, existed: inserted.length === 0 };
}

function noteLabel(note: { title: string; body: string }): string {
  const firstLine =
    note.title.trim() ||
    note.body
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find(Boolean) ||
    "Note";
  const oneLine = firstLine.replace(/\s+/g, " ");
  return oneLine.length > 80 ? `${oneLine.slice(0, 79).trimEnd()}…` : oneLine;
}

function confirmation(input: {
  created: PmNoteCreated[];
  failed: PmNoteFailure[];
}): string {
  const lines: string[] = [];
  if (input.created.length > 0) {
    const projects = [...new Set(input.created.map((entry) => entry.projectName))];
    lines.push(
      `Filed ${input.created.length} note${input.created.length === 1 ? "" : "s"} to ${projects.join(", ")}:`,
    );
    for (const entry of input.created) {
      lines.push(
        `- “${noteLabel(entry.note)}” → ${entry.projectName} (${entry.noteId})${
          entry.existed ? " — already filed for this request" : ""
        }`,
      );
    }
  }
  if (input.failed.length > 0) {
    lines.push(
      `${input.created.length === 0 ? "Filed no notes." : "Could not file"} ${
        input.failed.length
      } note${input.failed.length === 1 ? "" : "s"}:`,
    );
    for (const entry of input.failed) {
      lines.push(`- “${noteLabel(entry)}”: ${entry.error}`);
    }
  }
  return lines.join("\n");
}

/**
 * File one or many PM chat notes into the existing project-notes store.
 *
 * This is capture only: each item is validated and written independently so a
 * bad item cannot discard the valid notes in the same batch. The conversation
 * project is the default; a note's `#shorthand` or an explicit project uses the
 * same alias rules as global capture, and an ambiguous destination fails that
 * item with candidates so the PM can ask the user. No ticket, worker, board
 * write or second note store is involved.
 */
export async function createPmNotes(
  db: Db,
  store: Pick<EventStore, "bus">,
  input: CreatePmNotesInput,
): Promise<CreatePmNotesResult> {
  const projects = await loadRouteProjects(db);
  const byId = new Map(projects.map((project) => [project.id, project]));
  const conversationProject = byId.get(input.conversationProjectId);
  if (!conversationProject) throw new Error("Unknown project");

  let batchDestination: DestinationResult;
  if (input.projectId) batchDestination = resolveProjectId(input.projectId, byId);
  else if (input.project) batchDestination = resolveProjectReference(input.project, projects);
  else {
    batchDestination = {
      project: conversationProject,
      basis: null,
      confidence: null,
      shorthand: null,
    };
  }

  const created: PmNoteCreated[] = [];
  const failed: PmNoteFailure[] = [];
  const newlyFiledProjects = new Set<string>();

  for (const [index, draft] of input.notes.entries()) {
    const title = String(draft.title ?? "");
    const body = String(draft.body ?? "");
    const originKey = noteOriginKey(input.conversationId, input.requestKey, index);

    // A retry must be a pure replay: return the note from the first attempt
    // before re-resolving routing, even if the project aliases changed.
    const existing = await findPmNote(db, originKey);
    if (existing) {
      created.push({
        index,
        noteId: existing.note.id,
        projectId: existing.projectId,
        projectName: existing.projectName,
        existed: true,
        note: existing.note,
      });
      continue;
    }

    const invalid = validateNote(title, body);
    if (invalid) {
      failed.push({
        index,
        title,
        body,
        error: invalid,
        reason: "invalid",
        candidates: [],
      });
      continue;
    }

    const shorthand = resolveShorthand(body, projects, byId);
    const destination: DestinationResult =
      shorthand ??
      (draft.projectId
        ? resolveProjectId(draft.projectId, byId)
        : draft.project
          ? resolveProjectReference(draft.project, projects)
          : batchDestination);

    if (!isDestination(destination)) {
      failed.push({
        index,
        title,
        body,
        error: destination.error,
        reason: destination.reason,
        candidates: destination.candidates,
      });
      continue;
    }

    try {
      const stored = await storePmNote(db, {
        originKey,
        projectId: destination.project.id,
        title,
        body,
        basis: destination.basis,
        confidence: destination.confidence,
        shorthand: destination.shorthand,
        capturedVia: input.capturedVia ?? "pm-chat",
        sourceConversationId: input.sourceConversationId ?? null,
      });
      created.push({
        index,
        noteId: stored.note.id,
        projectId: stored.projectId,
        projectName: stored.projectName,
        existed: stored.existed,
        note: stored.note,
      });
      if (!stored.existed) newlyFiledProjects.add(stored.projectId);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      failed.push({
        index,
        title,
        body,
        error: `Could not file this note: ${message}`,
        reason: "failed",
        candidates: [],
      });
    }
  }

  for (const projectId of newlyFiledProjects) {
    store.bus.emit("message", { kind: "notes", projectId });
  }

  return {
    requestKey: input.requestKey,
    project: { id: conversationProject.id, name: conversationProject.name },
    created,
    failed,
    message: confirmation({ created, failed }),
  };
}
