import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import {
  MAX_PROJECT_NOTE_BODY,
  MAX_PROJECT_NOTE_TITLE,
  PROJECT_NOTE_STATUS_LABELS,
  type ProjectNoteSummary,
  type ProjectNoteView,
} from "@autopilot/contracts";
import { postCommand, relativeTime } from "../lib/api";
import {
  filterNotes,
  NOTE_FILTERS,
  noteDisplayTitle,
  noteQuote,
  noteStatusLabel,
  taskStatusLabel,
  type NoteFilter,
} from "../lib/notes";
import { store, type UiState } from "../lib/store";
import { Markdown } from "./Markdown";
import * as I from "./icons";

const NOTE_SAVE_DELAY = 700;

function noteUrl(projectId: string, noteId?: string): string {
  const base = `/api/projects/${encodeURIComponent(projectId)}/notes`;
  return noteId ? `${base}/${encodeURIComponent(noteId)}` : base;
}

async function readJson<T>(response: Response): Promise<T> {
  const json = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new Error(typeof json?.error === "string" ? json.error : `HTTP ${response.status}`);
  }
  return json as T;
}

function needsReload(error: string | undefined): boolean {
  return Boolean(error && /changed in another window|revision|reload/i.test(error));
}

/**
 * Rough notes inside Planning.
 *
 * The collection and the full-height editor are one tab branch, not a second
 * chat: there is no composer, transcript or per-note conversation. Notes are
 * project-scoped, and the only bridge to the PM is an explicit, editable quote
 * placed in the existing composer by the parent.
 */
export function NotesWorkspace({
  state,
  projectId,
  initialNoteId,
  onDiscuss,
  onRefine,
  onCountChange,
}: {
  state: UiState;
  projectId: string;
  initialNoteId?: string | null;
  onDiscuss: (note: Pick<ProjectNoteView, "title" | "body">) => void;
  /** Open the existing PM composer with these notes named; it never sends. */
  onRefine?: (notes: Array<{ id: string; title: string }>) => void;
  onCountChange?: (count: number) => void;
}) {
  const [notes, setNotes] = useState<ProjectNoteSummary[]>([]);
  const [listLoading, setListLoading] = useState(true);
  const [listError, setListError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<NoteFilter>("all");
  const [selectedId, setSelectedId] = useState<string | null>(initialNoteId ?? null);
  const [isNew, setIsNew] = useState(false);
  const [note, setNote] = useState<ProjectNoteView | null>(null);
  const [noteLoading, setNoteLoading] = useState(Boolean(initialNoteId));
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [savedAt, setSavedAt] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [conflict, setConflict] = useState<string | null>(null);
  const [preview, setPreview] = useState(false);
  const [busy, setBusy] = useState(false);
  const [promoteOpen, setPromoteOpen] = useState(false);
  const [banner, setBanner] = useState<string | null>(null);
  const [refineSelection, setRefineSelection] = useState<Set<string>>(new Set());

  const titleRef = useRef<HTMLInputElement | null>(null);
  const noteRef = useRef<ProjectNoteView | null>(null);
  const selectedRef = useRef<string | null>(selectedId);
  const isNewRef = useRef(false);
  const dirtyRef = useRef(false);
  const conflictRef = useRef<string | null>(null);
  const draftRef = useRef({ title: "", body: "" });
  const flushRef = useRef<() => Promise<boolean>>(async () => false);

  selectedRef.current = selectedId;
  isNewRef.current = isNew;

  const setDirtyValue = useCallback((next: boolean) => {
    dirtyRef.current = next;
    setDirty(next);
  }, []);

  const setConflictValue = useCallback((next: string | null) => {
    conflictRef.current = next;
    setConflict(next);
  }, []);

  const setTitleDraft = useCallback((next: string) => {
    draftRef.current.title = next;
    setTitle(next);
    setDirtyValue(true);
  }, [setDirtyValue]);

  const setBodyDraft = useCallback((next: string) => {
    draftRef.current.body = next;
    setBody(next);
    setDirtyValue(true);
  }, [setDirtyValue]);

  const applyNote = useCallback((view: ProjectNoteView) => {
    noteRef.current = view;
    setNote(view);
    setSelectedId(view.id);
    selectedRef.current = view.id;
    setIsNew(false);
    isNewRef.current = false;
    draftRef.current = { title: view.title, body: view.body };
    setTitle(view.title);
    setBody(view.body);
    setDirtyValue(false);
    setConflictValue(null);
    setError(null);
  }, [setConflictValue, setDirtyValue]);

  const loadList = useCallback(async (signal?: AbortSignal) => {
    const params = new URLSearchParams({ includeArchived: "1", includeDismissed: "1" });
    if (query.trim()) params.set("q", query.trim());
    try {
      const data = await readJson<{ notes?: ProjectNoteSummary[] }>(
        await fetch(`${noteUrl(projectId)}?${params.toString()}`, { signal }),
      );
      if (signal?.aborted) return;
      const list = Array.isArray(data.notes) ? data.notes : [];
      setNotes(list);
      setRefineSelection((current) => {
        const visible = new Set(
          list
            .filter((item) => item.status === "raw" || item.status === "shaping")
            .map((item) => item.id),
        );
        return new Set([...current].filter((id) => visible.has(id)));
      });
      onCountChange?.(
        list.filter((item) => item.status !== "archived" && item.status !== "dismissed").length,
      );
      setListError(null);
    } catch (err) {
      if (signal?.aborted) return;
      setListError(err instanceof Error ? err.message : String(err));
    } finally {
      if (!signal?.aborted) setListLoading(false);
    }
  }, [projectId, query, onCountChange]);

  // Search is server-side because it must match the body; the lifecycle chips
  // then filter the returned collection instantly.
  useEffect(() => {
    const controller = new AbortController();
    setListLoading(true);
    const timer = setTimeout(() => void loadList(controller.signal), 180);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [loadList, state.notesVersion]);

  // Load the full body only when a note is opened, and never replace a dirty
  // local draft with a refresh from another window.
  useEffect(() => {
    if (!selectedId || isNewRef.current) {
      if (!selectedId) {
        setNote(null);
        noteRef.current = null;
        setNoteLoading(false);
      }
      return;
    }
    const controller = new AbortController();
    const same = noteRef.current?.id === selectedId;
    if (!same) setNoteLoading(true);
    void (async () => {
      try {
        const data = await readJson<{ note?: ProjectNoteView }>(
          await fetch(noteUrl(projectId, selectedId), { signal: controller.signal }),
        );
        if (controller.signal.aborted || !data.note) return;
        if (dirtyRef.current && noteRef.current?.id === selectedId) return;
        applyNote(data.note);
      } catch (err) {
        if (controller.signal.aborted) return;
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        if (!controller.signal.aborted) setNoteLoading(false);
      }
    })();
    return () => controller.abort();
  }, [projectId, selectedId, state.notesVersion, applyNote]);

  // A ticket backlink can change the requested note while this tab is mounted.
  useEffect(() => {
    if (initialNoteId && initialNoteId !== selectedRef.current) {
      setIsNew(false);
      isNewRef.current = false;
      setSelectedId(initialNoteId);
      selectedRef.current = initialNoteId;
    }
  }, [initialNoteId]);

  const flush = useCallback(async (): Promise<boolean> => {
    if (!dirtyRef.current) return true;
    if (conflictRef.current) return false;
    const hasText = draftRef.current.title.trim() || draftRef.current.body.trim();
    if (isNewRef.current && !hasText) {
      setDirtyValue(false);
      return true;
    }

    const snapshot = { ...draftRef.current };
    setSaving(true);
    setError(null);
    try {
      const current = noteRef.current;
      const response =
        !current || isNewRef.current
          ? await postCommand("projectNote.create", {
              projectId,
              title: snapshot.title,
              body: snapshot.body,
            })
          : await postCommand("projectNote.update", {
              projectId,
              noteId: current.id,
              title: snapshot.title,
              body: snapshot.body,
              expectedRevision: current.revision,
            });
      if (!response.ok) {
        const message = response.error ?? "The note could not be saved.";
        if (needsReload(message)) setConflictValue(message);
        setError(message);
        return false;
      }
      const view = response.result?.note as ProjectNoteView | undefined;
      if (!view) {
        setError("The note was saved but could not be read back.");
        return false;
      }
      noteRef.current = view;
      setNote(view);
      setSelectedId(view.id);
      selectedRef.current = view.id;
      setIsNew(false);
      isNewRef.current = false;
      setSavedAt(Date.now());
      const changedSince =
        snapshot.title !== draftRef.current.title || snapshot.body !== draftRef.current.body;
      setDirtyValue(changedSince);
      void loadList();
      return true;
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return false;
    } finally {
      setSaving(false);
    }
  }, [loadList, projectId, setConflictValue, setDirtyValue]);

  flushRef.current = flush;

  const canEdit = isNew || note?.status === "raw" || note?.status === "shaping";

  useEffect(() => {
    if (!dirty || !canEdit || conflict) return;
    const timer = setTimeout(() => void flushRef.current(), NOTE_SAVE_DELAY);
    return () => clearTimeout(timer);
  }, [title, body, dirty, canEdit, conflict]);

  const startNew = async () => {
    if (!(await flush())) return;
    setIsNew(true);
    isNewRef.current = true;
    setSelectedId(null);
    selectedRef.current = null;
    setNote(null);
    noteRef.current = null;
    draftRef.current = { title: "", body: "" };
    setTitle("");
    setBody("");
    setDirtyValue(false);
    setConflictValue(null);
    setError(null);
    setSavedAt(null);
    setPreview(false);
    setBanner(null);
    setNoteLoading(false);
    setTimeout(() => titleRef.current?.focus(), 0);
  };

  const selectNote = async (noteId: string) => {
    if (noteId === selectedRef.current) return;
    if (!(await flush())) return;
    setIsNew(false);
    isNewRef.current = false;
    setSelectedId(noteId);
    selectedRef.current = noteId;
    setConflictValue(null);
    setError(null);
    setSavedAt(null);
    setPreview(false);
    setBanner(null);
  };

  const shape = async () => {
    if (!(await flush())) return;
    const current = noteRef.current;
    if (!current) return;
    if (!draftRef.current.title.trim()) {
      setError("Give the note a title before shaping it.");
      titleRef.current?.focus();
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const response = await postCommand("projectNote.shape", {
        projectId,
        noteId: current.id,
        expectedRevision: current.revision,
      });
      if (!response.ok) {
        if (needsReload(response.error)) setConflictValue(response.error ?? null);
        setError(response.error ?? "The note could not be shaped.");
        return;
      }
      const view = response.result?.note as ProjectNoteView | undefined;
      if (view) applyNote(view);
      setBanner("Note is now shaping.");
      void loadList();
    } finally {
      setBusy(false);
    }
  };

  const archive = async () => {
    if (!(await flush())) return;
    const current = noteRef.current;
    if (!current) return;
    await archiveNote(current.id, current.revision, current.id === selectedRef.current);
  };

  const archiveRow = async (item: ProjectNoteSummary) => {
    if (!(await flush())) return;
    const selected = item.id === selectedRef.current;
    const revision = selected ? (noteRef.current?.revision ?? item.revision) : item.revision;
    await archiveNote(item.id, revision, selected);
  };

  const archiveNote = async (noteId: string, revision: number, selected: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const response = await postCommand("projectNote.archive", {
        projectId,
        noteId,
        expectedRevision: revision,
      });
      if (!response.ok) {
        setError(response.error ?? "The note could not be archived.");
        return;
      }
      const view = response.result?.note as ProjectNoteView | undefined;
      if (view && selected) applyNote(view);
      setBanner("Note archived. Restore it from the Archived filter.");
      void loadList();
    } finally {
      setBusy(false);
    }
  };

  const restore = async () => {
    const current = noteRef.current;
    if (!current) return;
    setBusy(true);
    setError(null);
    try {
      const response = await postCommand("projectNote.restore", {
        projectId,
        noteId: current.id,
        expectedRevision: current.revision,
      });
      if (!response.ok) {
        setError(response.error ?? "The note could not be restored.");
        return;
      }
      const view = response.result?.note as ProjectNoteView | undefined;
      if (view) applyNote(view);
      setBanner("Note restored.");
      void loadList();
    } finally {
      setBusy(false);
    }
  };

  const openPromote = async () => {
    if (!(await flush())) return;
    if (!noteRef.current) return;
    if (!draftRef.current.title.trim()) {
      setError("Give the note a title before promoting it.");
      titleRef.current?.focus();
      return;
    }
    setPromoteOpen(true);
  };

  const discuss = () => {
    const current = noteRef.current;
    if (!current && !isNew) return;
    onDiscuss({ title: draftRef.current.title, body: draftRef.current.body });
  };

  const filtered = filterNotes(notes, filter);
  const activeCount = notes.filter(
    (item) => item.status !== "archived" && item.status !== "dismissed",
  ).length;
  const selectedNotes = notes.filter((item) => refineSelection.has(item.id));

  const toggleRefineSelection = (noteId: string) => {
    setRefineSelection((current) => {
      const next = new Set(current);
      if (next.has(noteId)) next.delete(noteId);
      else next.add(noteId);
      return next;
    });
  };

  const refineNotes = (items: Array<{ id: string; title: string }>) => {
    if (!onRefine || items.length === 0) return;
    onRefine(items);
  };

  const refineCurrent = () => {
    const current = noteRef.current;
    if (!current) return;
    refineNotes([{ id: current.id, title: noteDisplayTitle(current) }]);
  };
  const displayTitle = noteDisplayTitle({ title, body });
  const saveText = conflict
    ? "Not saved — reload required"
    : saving
      ? "Saving…"
      : dirty
        ? "Unsaved changes"
        : savedAt
          ? "Saved just now"
          : note
            ? `Saved · updated ${relativeTime(note.updatedAt)}`
            : "";

  const onEditorKeyDown = (event: KeyboardEvent) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
      event.preventDefault();
      void flush();
    }
  };

  return (
    <div className="notes-workspace" role="tabpanel" aria-label="Rough notes">
      <aside className="notes-collection" aria-label="Notes collection">
        <header className="notes-collection-head">
          <div>
            <strong>Notes</strong>
            <span className="count">{activeCount}</span>
          </div>
          <button className="btn tiny" onClick={() => void startNew()}>
            <I.IconPlus size={11} /> New note
          </button>
        </header>
        {onRefine && selectedNotes.length > 0 ? (
          <div className="notes-refine-selection" role="status">
            <span>{selectedNotes.length} selected</span>
            <button
              className="btn tiny primary"
              onClick={() =>
                refineNotes(
                  selectedNotes.map((item) => ({ id: item.id, title: noteDisplayTitle(item) })),
                )
              }
            >
              Refine selected with PM
            </button>
            <button className="btn tiny" onClick={() => setRefineSelection(new Set())}>
              Clear
            </button>
          </div>
        ) : null}
        <input
          type="search"
          className="notes-search"
          aria-label="Search notes"
          placeholder="Search notes…"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <div className="notes-filters" role="group" aria-label="Filter notes by state">
          {NOTE_FILTERS.map((item) => (
            <button
              key={item.value}
              className="notes-filter"
              aria-pressed={filter === item.value}
              data-active={filter === item.value}
              onClick={() => setFilter(item.value)}
            >
              {item.label}
            </button>
          ))}
        </div>

        <div className="notes-list" aria-busy={listLoading}>
          {listLoading ? (
            <div className="notes-skeleton" aria-label="Loading notes">
              <span />
              <span />
              <span />
            </div>
          ) : listError ? (
            <div className="notes-list-empty">
              <p className="error-text">{listError}</p>
              <button className="btn tiny" onClick={() => void loadList()}>
                Retry
              </button>
            </div>
          ) : filtered.length === 0 ? (
            <div className="notes-list-empty">
              {notes.length === 0 ? (
                <p>
                  Capture an idea here. Shape it when it is worth a second look, then
                  promote it to a ticket.
                </p>
              ) : filter === "archived" ? (
                <p>No archived notes in this project.</p>
              ) : query.trim() ? (
                <p>No notes match this search.</p>
              ) : (
                <p>Nothing in this state yet.</p>
              )}
              {notes.length === 0 ? (
                <button className="btn tiny" onClick={() => void startNew()}>
                  New note
                </button>
              ) : query.trim() ? (
                <button className="btn tiny" onClick={() => setQuery("")}>
                  Clear search
                </button>
              ) : null}
            </div>
          ) : (
            filtered.map((item) => (
              <article
                key={item.id}
                className="notes-row"
                data-active={selectedId === item.id}
              >
                {item.status === "raw" || item.status === "shaping" ? (
                  <input
                    type="checkbox"
                    className="notes-row-select"
                    aria-label={`Select ${noteDisplayTitle(item)} for refinement`}
                    checked={refineSelection.has(item.id)}
                    onChange={() => toggleRefineSelection(item.id)}
                  />
                ) : null}
                <button
                  className="notes-row-open"
                  aria-current={selectedId === item.id ? "true" : undefined}
                  onClick={() => void selectNote(item.id)}
                >
                  <span className="notes-row-top">
                    <strong>{noteDisplayTitle(item)}</strong>
                    <span className={`pill note-${item.status}`}>
                      {PROJECT_NOTE_STATUS_LABELS[item.status]}
                    </span>
                  </span>
                  <span className="notes-row-excerpt">
                    {item.excerpt || "No text yet"}
                  </span>
                  <span className="notes-row-meta">
                    {relativeTime(item.updatedAt)}
                    {item.producedTickets.length > 0
                      ? ` · ${item.producedTickets.map((ticket) => ticket.title).join(", ")}`
                      : item.promotedTask
                        ? ` · ${item.promotedTask.title}`
                        : ""}
                    {item.status === "dismissed" && item.dismissedReason
                      ? ` · ${item.dismissedReason}`
                      : ""}
                  </span>
                </button>
                {item.status === "raw" || item.status === "shaping" ? (
                  <button
                    className="notes-row-archive"
                    title="Archive note"
                    aria-label={`Archive ${noteDisplayTitle(item)}`}
                    onClick={() => void archiveRow(item)}
                  >
                    <I.IconArchive size={12} />
                  </button>
                ) : null}
              </article>
            ))
          )}
        </div>
      </aside>

      <section
        className="notes-editor"
        aria-label="Note editor"
        onKeyDown={onEditorKeyDown}
      >
        {banner ? (
          <div className="notes-banner" role="status">
            <span>{banner}</span>
            <button className="icon-btn" aria-label="Dismiss note message" onClick={() => setBanner(null)}>
              ×
            </button>
          </div>
        ) : null}
        {error ? (
          <div className="planning-error" role="alert">
            <span>{error}</span>
            <button className="icon-btn" aria-label="Dismiss note error" onClick={() => setError(null)}>
              ×
            </button>
          </div>
        ) : null}
        {conflict ? (
          <div className="notes-conflict" role="alert">
            <p>{conflict} Your draft stays here until you reload.</p>
            <div className="row">
              <button
                className="btn tiny"
                onClick={() => {
                  setConflictValue(null);
                  if (selectedRef.current) {
                    const id = selectedRef.current;
                    setSelectedId(null);
                    setTimeout(() => setSelectedId(id), 0);
                  }
                }}
              >
                Reload note
              </button>
            </div>
          </div>
        ) : null}

        {noteLoading ? (
          <div className="notes-editor-empty">Loading note…</div>
        ) : !note && !isNew ? (
          <div className="notes-editor-empty">
            <h2>Select a note, or start a new one.</h2>
            <p>Notes are project-scoped. They never become a second conversation.</p>
            <button className="btn primary" onClick={() => void startNew()}>
              <I.IconPlus size={12} /> New note
            </button>
          </div>
        ) : note && !canEdit ? (
          <div className="notes-readonly">
            <div className="notes-status-line">
              <span className={`pill note-${note.status}`}>{noteStatusLabel(note.status)}</span>
              <span className="hint">{noteStatusLabel(note.status)} note</span>
            </div>
            <h1 className="notes-title-readonly">{noteDisplayTitle(note)}</h1>
            {note.producedTickets.length > 0 ? (
              <div className="notes-promoted-banner">
                <span>
                  Promoted; this archived note links to{" "}
                  <strong>{note.producedTickets.length}</strong>{" "}
                  {note.producedTickets.length === 1 ? "ticket" : "tickets"}:
                </span>
                <div className="notes-produced-tickets">
                  {note.producedTickets.map((ticket) => (
                    <button
                      key={ticket.id}
                      className="btn tiny"
                      onClick={() => store.openProjectTask(ticket.id)}
                    >
                      {ticket.title} · {taskStatusLabel(ticket.status)}{" "}
                      <I.IconArrowRight size={11} />
                    </button>
                  ))}
                </div>
                {onRefine ? (
                  <button
                    className="btn tiny primary"
                    onClick={() => refineCurrent()}
                  >
                    Refine with PM to update a ticket
                  </button>
                ) : null}
              </div>
            ) : note.status === "promoted" && note.promotedTask ? (
              <div className="notes-promoted-banner">
                <span>
                  Promoted to <strong>{note.promotedTask.title}</strong> ·{" "}
                  {taskStatusLabel(note.promotedTask.status)}
                </span>
                <button
                  className="btn tiny primary"
                  onClick={() => store.openProjectTask(note.promotedTask!.id)}
                >
                  Open ticket <I.IconArrowRight size={11} />
                </button>
              </div>
            ) : null}
            {note.status === "archived" && note.producedTickets.length === 0 ? (
              <div className="notes-promoted-banner archived">
                <span>Archived {note.archivedAt ? relativeTime(note.archivedAt) : ""}. Restore it to keep editing.</span>
                <button className="btn tiny" disabled={busy} onClick={() => void restore()}>
                  <I.IconRestore size={11} /> Restore
                </button>
              </div>
            ) : null}
            {note.status === "dismissed" ? (
              <div className="notes-promoted-banner archived">
                <span>
                  Dismissed from refinement
                  {note.dismissedReason ? `: ${note.dismissedReason}` : "."} It created no
                  ticket and remains recoverable.
                </span>
                <button className="btn tiny" disabled={busy} onClick={() => void restore()}>
                  <I.IconRestore size={11} /> Recover
                </button>
              </div>
            ) : null}
            <div className="notes-readonly-body">
              {note.body.trim() ? <Markdown text={note.body} /> : <p className="hint">No text yet.</p>}
            </div>
            <div className="notes-editor-foot">
              <span className="hint">
                {note.promotedAt
                  ? `Promoted ${relativeTime(note.promotedAt)}`
                  : `Updated ${relativeTime(note.updatedAt)}`}
              </span>
            </div>
          </div>
        ) : (
          <>
            <div className="notes-editor-head">
              <div className="notes-title-row">
                <input
                  ref={titleRef}
                  className="notes-title-input"
                  aria-label="Note title"
                  placeholder="Untitled note"
                  value={title}
                  maxLength={MAX_PROJECT_NOTE_TITLE}
                  onChange={(event) => setTitleDraft(event.target.value)}
                  onBlur={() => void flush()}
                />
                <span className={`pill note-${note?.status ?? "raw"}`}>
                  {PROJECT_NOTE_STATUS_LABELS[note?.status ?? "raw"]}
                </span>
              </div>
              <div className="notes-status-line">
                <span className="hint" role="status" aria-live="polite">
                  {saveText || "Not saved yet"}
                </span>
                <span className="grow" />
                <button
                  className="btn tiny"
                  aria-pressed={preview}
                  onClick={() => setPreview((value) => !value)}
                >
                  {preview ? "Edit" : "Preview"}
                </button>
              </div>
            </div>
            <div className="notes-editor-body">
              {preview ? (
                <div className="notes-preview">
                  {body.trim() ? <Markdown text={body} /> : <p className="hint">Nothing to preview yet.</p>}
                </div>
              ) : (
                <textarea
                  className="notes-body-input"
                  aria-label="Note body"
                  placeholder="Write the rough idea. Markdown is fine."
                  value={body}
                  maxLength={MAX_PROJECT_NOTE_BODY}
                  onChange={(event) => setBodyDraft(event.target.value)}
                  onBlur={() => void flush()}
                  autoFocus={isNew}
                />
              )}
            </div>
            <div className="notes-editor-foot">
              {note?.status === "raw" ? (
                <button className="btn tiny" disabled={busy || saving} onClick={() => void shape()}>
                  Shape
                </button>
              ) : null}
              {note?.status === "shaping" ? (
                <button className="btn tiny primary" disabled={busy || saving} onClick={() => void openPromote()}>
                  Promote to ticket
                </button>
              ) : null}
              <button className="btn tiny" disabled={busy || saving} onClick={() => void archive()}>
                <I.IconArchive size={11} /> Archive
              </button>
              <span className="grow" />
              {onRefine ? (
                <button className="btn tiny primary" disabled={busy || saving} onClick={refineCurrent}>
                  Refine with PM
                </button>
              ) : null}
              <button className="btn tiny" onClick={discuss}>
                Discuss with PM
              </button>
            </div>
            <p className="notes-autosave-hint">
              Autosaves while raw or shaping · ⌘/Ctrl+S saves now ·{" "}
              {maxLengthSummary(title, body)}
            </p>
          </>
        )}
      </section>

      {promoteOpen && note ? (
        <PromoteNoteDialog
          note={note}
          projectId={projectId}
          onClose={() => setPromoteOpen(false)}
          onPromoted={(view) => {
            applyNote(view);
            setPromoteOpen(false);
            setBanner(
              `Promoted to ${view.promotedTask?.title ?? "a planning ticket"}.`,
            );
            void loadList();
            void store.refreshProjectTasks();
          }}
        />
      ) : null}
    </div>
  );
}

function maxLengthSummary(title: string, body: string): string {
  if (title.length > MAX_PROJECT_NOTE_TITLE * 0.9) {
    return `${title.length}/${MAX_PROJECT_NOTE_TITLE} title`;
  }
  if (body.length > MAX_PROJECT_NOTE_BODY * 0.9) {
    return `${body.length}/${MAX_PROJECT_NOTE_BODY} body`;
  }
  return `${body.trim() ? body.trim().split(/\s+/).length : 0} words`;
}

function PromoteNoteDialog({
  note,
  projectId,
  onClose,
  onPromoted,
}: {
  note: ProjectNoteView;
  projectId: string;
  onClose: () => void;
  onPromoted: (note: ProjectNoteView) => void;
}) {
  const [title, setTitle] = useState(note.title);
  const [objective, setObjective] = useState(note.body);
  const [status, setStatus] = useState<"backlog" | "planned">("backlog");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const response = await postCommand("projectNote.promote", {
        projectId,
        noteId: note.id,
        expectedRevision: note.revision,
        title,
        objective,
        status,
      });
      if (!response.ok) {
        setError(response.error ?? "The note could not be promoted.");
        return;
      }
      const view = response.result?.note as ProjectNoteView | undefined;
      if (!view) {
        setError("The ticket was created but the note could not be read back.");
        return;
      }
      onPromoted(view);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="overlay"
      onKeyDown={(event) => {
        if (event.key === "Escape" && !busy) onClose();
      }}
    >
      <form
        className="modal notes-promote-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Promote note to ticket"
        onSubmit={submit}
      >
        <div className="modal-head">
          Promote note to ticket
          <button type="button" className="icon-btn" aria-label="Close promotion dialog" onClick={onClose} disabled={busy}>
            ×
          </button>
        </div>
        <div className="modal-body">
          <p className="notes-promote-source">
            From note: <strong>{noteDisplayTitle(note)}</strong>{" "}
            <span className={`pill note-${note.status}`}>{PROJECT_NOTE_STATUS_LABELS[note.status]}</span>
          </p>
          <label className="field">
            <span>Ticket title</span>
            <input
              autoFocus
              value={title}
              maxLength={MAX_PROJECT_NOTE_TITLE}
              onChange={(event) => setTitle(event.target.value)}
              required
            />
          </label>
          <label className="field">
            <span>Objective</span>
            <textarea
              rows={10}
              value={objective}
              maxLength={MAX_PROJECT_NOTE_BODY}
              onChange={(event) => setObjective(event.target.value)}
            />
          </label>
          <fieldset className="notes-promote-column">
            <legend>Column</legend>
            <label>
              <input
                type="radio"
                name="promote-column"
                checked={status === "backlog"}
                onChange={() => setStatus("backlog")}
              />
              Backlog
            </label>
            <label>
              <input
                type="radio"
                name="promote-column"
                checked={status === "planned"}
                onChange={() => setStatus("planned")}
              />
              Planned
            </label>
          </fieldset>
          <p className="hint">
            Creates one feature ticket. It does not start a worker or open a PM conversation.
          </p>
          {error ? (
            <p className="error-text" role="alert">
              {error}
            </p>
          ) : null}
        </div>
        <div className="modal-foot">
          <button type="button" className="btn" onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <button type="submit" className="btn primary" disabled={busy || !title.trim()}>
            {busy ? "Promoting…" : "Promote to ticket"}
          </button>
        </div>
      </form>
    </div>
  );
}

// Re-exported so the quote contract is easy to inspect beside the component.
export { noteQuote };
