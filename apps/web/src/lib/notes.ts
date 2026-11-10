import type { ProjectNoteStatus, ProjectNoteSummary } from "@autopilot/contracts";

/** The maximum quote length the Discuss with PM handoff may pre-fill. */
export const NOTE_QUOTE_LIMIT = 8_000;

/**
 * A one-line display title for a note.
 *
 * Raw notes do not require a title, but the collection still needs a readable
 * row. The first non-empty body line is the derived title; it is never written
 * back to the note.
 */
export function noteDisplayTitle(note: { title: string; excerpt?: string; body?: string }): string {
  const title = note.title.trim();
  if (title) return title;
  const firstLine = String(note.body ?? note.excerpt ?? "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean);
  return firstLine ? firstLine.slice(0, 120) : "Untitled note";
}

/**
 * The exact, bounded text Discuss with PM puts in the existing composer.
 *
 * It is ordinary editable text: nothing sends it, and no note-specific chat
 * state is created. The truncation marker is deliberately explicit so a long
 * note is never silently misrepresented.
 */
export function noteQuote(
  note: { title: string; body?: string },
  limit = NOTE_QUOTE_LIMIT,
): string {
  const title = noteDisplayTitle(note);
  const body = String(note.body ?? "");
  if (!body.trim()) return `About this note — ${title}`;
  const excerpt =
    body.length > limit
      ? `${body.slice(0, limit).trimEnd()}\n\n… (note truncated; open Notes to read the rest)`
      : body;
  return `About this note — ${title}\n\n${excerpt}`;
}

export function noteStatusLabel(status: ProjectNoteStatus): string {
  return status[0]!.toUpperCase() + status.slice(1);
}

/** The ticket status shown beside a promoted note's origin link. */
export function taskStatusLabel(status: string): string {
  return status
    .split("_")
    .map((part) => (part ? part[0]!.toUpperCase() + part.slice(1) : part))
    .join(" ");
}

/** The four collection chips; All is not a stored status. */
export type NoteFilter = "all" | ProjectNoteStatus;

export const NOTE_FILTERS: Array<{ value: NoteFilter; label: string }> = [
  { value: "all", label: "All" },
  { value: "raw", label: "Raw" },
  { value: "shaping", label: "Shaping" },
  { value: "archived", label: "Archived" },
  { value: "dismissed", label: "Dismissed" },
];

/**
 * Apply a lifecycle chip locally.
 *
 * Search runs on the server because it must match the body too, but the chips
 * are instant so switching between All/Raw/Shaping does not refetch.
 */
export function filterNotes(notes: ProjectNoteSummary[], filter: NoteFilter): ProjectNoteSummary[] {
  if (filter === "all") {
    return notes.filter((note) => note.status !== "archived" && note.status !== "dismissed");
  }
  return notes.filter((note) => note.status === filter);
}

/** Notes that can start or continue a PM refinement. */
export function refinableNotes(notes: ProjectNoteSummary[]): ProjectNoteSummary[] {
  return notes.filter((note) => note.status === "raw" || note.status === "shaping");
}
