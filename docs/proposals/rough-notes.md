# Rough notes — scope proposal

> **Status:** proposed for review. This document is the deliverable; no
> implementation has started.
>
> **Update (ptask_5827caa1ed):** the PM now has a capture-only note-create
> tool. The no-PM-mutation boundary below still applies to shaping, promotion,
> archiving, deletion and ticket creation; notes created from chat are ordinary
> raw notes.
>
> **Approved direction:** G2 from design review `dreview_35f41784fd`, pinned
> version `dver_bd177da107` (v1) — *Notes as a Planning tab: browse a collection
> and edit at full height in a Notes tab beside Conversation, Decisions and
> History.*
>
> **Approval gate:** implementation begins only after the user approves this
> scope. Technical decomposition belongs to the implementation worker.

## 1. Summary

Rough notes is the missing input layer above the planning board. It is a
project-scoped place to capture an unfinished thought, refine it without
leaving the project, and promote the result into a planning ticket. The note is
the rough material; the ticket is the commitment. They are intentionally
different objects.

The recommended shape is a **Notes tab inside the Planning workspace**, sitting
beside Conversation, Decisions and History. The tab opens a collection on the
left and a full-height editor on the right. A note has one of four states —
`raw`, `shaping`, `promoted`, `archived` — and only an explicit **Promote**
action turns a note into a ticket. Promotion creates a normal planning ticket
and keeps a local origin link that is shown from both sides. It never starts a
worker.

This is not a second chat, a wiki, or a cross-project idea board. Only the local
user writes notes. The PM can see note text only when the user explicitly quotes
it into the one PM conversation. No agent may create, edit, promote, archive or
act on a note in v1.

## 2. Problem and product fit

Today an idea can enter Autopilot in three accidental places:

- a PM chat message that is never shaped into a ticket;
- a task objective written before the idea is understood;
- a note in some external app with no project association.

None of those is a good capture surface. The PM conversation is a thinking
partner, not a filing cabinet. A task objective is a commitment, not a draft.
A standalone notes app has no project context and no path into the board.

Rough notes fills the gap with the smallest useful object:

```text
raw note  ->  shaping note  ->  promoted note  ->  planning ticket
    ^              |                  |
    |              v                  v
  capture      refine / discuss    origin link
    |
    +------ archived (restorable) ------+
```

The feature should make the path from "I had an idea" to "there is a ticket for
this" short without pretending the idea was understood before it was.

Existing surfaces do most of the work:

- the Planning view already owns project-scoped work;
- the board and ticket detail already own the commitment;
- the project tab already scopes every request to one project;
- the PM already owns conversation and shaping.

Rough notes adds one collection and one promotion transaction. It should not add
a new top-level workbench view, a new tracker, or a new conversation.

## 3. Decisions at a glance

| Decision | Recommendation |
| --- | --- |
| Where notes live | `project_notes`, one project per note, no cross-project records |
| How notes are reached | A **Notes** tab in Planning, beside Conversation, Decisions and History |
| Collection layout | List/search/filter on the left; full-height editor on the right |
| Note body | Markdown text plus a title; no structured form until promotion |
| Lifecycle | `raw` → `shaping` → `promoted`; `raw`/`shaping` → `archived` → restore |
| Editing | Autosave while raw/shaping; promoted and archived notes are read-only |
| Promotion | Explicit modal; creates **one new** planning ticket in Backlog or Planned |
| What carries over | Project, title, body → objective; ticket title/objective editable at promotion |
| Origin link | `project_notes.promoted_task_id`, unique; ticket detail shows “From note” |
| Worker start | Never from promotion; “Spawn worker” remains a separate ticket action |
| Editing authority | The single local user only; no agent write path |
| PM relationship | One-way, user-initiated “Discuss with PM” quote; no note thread |
| Persistence | New `project_notes` table plus commands/read endpoints; small note-aware hooks in ticket read/update/delete; no new ticket columns |

## 4. Options considered

### Option A — Notes in the PM project context pane

Add a fourth view to the planning context panel (`Plan`, `Board`, `Workers`,
`Notes`). The PM conversation stays in the centre; notes appear in the narrow
resizable pane.

**Advantages**

- No new tab; notes are literally beside the PM.
- Cheap to reach while a conversation is open.
- Reuses the existing context-panel shell and resize behaviour.

**Costs**

- The pane is narrow (roughly 280–600 px) and already competes with the board,
  plan and workers for attention.
- Capturing and refining are the primary actions; they would happen in the worst
  writing surface in the app.
- Selecting a note would compete with PM focus (`panel.focus`) navigation.
- The panel can be hidden, so the feature can disappear without an obvious
  alternative entry point.
- It makes notes feel like PM output rather than the input above the PM.

**Verdict:** rejected. Good for glancing at a note, bad for writing one.

### Option B — Notes as a Planning tab (recommended, approved G2)

Add **Notes** as a fourth tab beside Conversation, Decisions and History in the
Planning workspace. When active, the centre pane becomes a collection and
full-height editor. The PM composer is not shown on the Notes tab.

**Advantages**

- Writing gets the full centre pane while remaining in project and planning
  context.
- Capture and promotion sit next to the conversation that can help shape the
  idea, without turning the note into a chat.
- One clear entry point per project; no new top-level navigation.
- Reuses project selection, the planning header, the existing Markdown renderer
  and the existing ticket detail.
- Matches the pinned design direction exactly.

**Costs**

- The current tab strip sits inside the conversation section header, and the
  composer auto-creates a conversation when a message is sent. Notes has to
  render as a centre-pane branch with no conversation, and conversation-only
  header actions and the composer must be hidden while it is active.
- Four tabs need clear labels, but the additional tab is still cheaper than a
  second navigation model.

**Verdict:** recommended.

### Option C — A dedicated notes view or Project-detail tab

Add Notes to the project detail page (beside Overview, Repositories, Harnesses)
or as a separate project-scoped workbench view.

**Advantages**

- Maximum canvas; notes have an obvious home of their own.
- Easy to link from the portfolio or project page.

**Costs**

- Splits the input layer from Planning, which is where shaping and ticket
  creation happen.
- The Project detail page is the project configuration/portfolio surface, not
  the daily work surface.
- A top-level notes view invites a cross-project list, contradicting the
  boundary that notes belong to one project.
- Duplicates the “which project am I in?” navigation already solved by the
  project tabs and Planning view.

**Verdict:** rejected for v1.

### Comparison

| Criterion | A: context pane | B: Planning tab | C: dedicated view |
| --- | --- | --- | --- |
| Writing surface | poor | strong | strong |
| Proximity to PM shaping | strongest | strong | weak |
| Project context | strong | strong | medium |
| New navigation | none | none | yes |
| Fits pinned direction | no | **yes** | no |
| Risk of becoming a second chat | medium | low | low |
| Implementation reuse | medium | high | medium |

**Recommendation:** Option B. Keep notes in the Planning tab, not in the context
pane and not in a new top-level view.

## 5. User flows

### 5.1 Capture a raw note

1. The user selects a project tab and opens **Planning → Notes**.
2. The collection shows non-archived notes for that project, newest first. The
   empty state says what the tab is for and offers **New note**.
3. **New note** opens a blank editor draft. An untouched draft is discarded; it
   does not create an empty row.
4. The first non-empty change creates the note in `raw` state. Edits autosave
   after a short pause and on blur. The status line reads `Saved`.
5. The note now has a title (optional in raw state), body and timestamps. The
   list entry shows the title, a one-line excerpt and a `Raw` pill.

Raw notes are deliberately unstructured. There is no required “problem”,
“audience” or “acceptance criteria” form. Those belong to shaping and
promotion.

### 5.2 Shape a note

1. The user selects a raw note and chooses **Shape**.
2. The editor requires a non-empty title; if the title is empty, focus moves to
   the title field and the transition is blocked with an inline explanation.
3. Status becomes `shaping`. The note remains fully editable.
4. The user can keep writing, or use **Discuss with PM** (§5.5) to think it
   through. The note stays the source; the conversation is not copied into it.
5. A shaping note exposes **Promote to ticket** as its primary action.

`shaping` is a status, not a wizard. There are no stage gates, completeness
scores or required sections. Refinement can be one sentence or ten paragraphs.

### 5.3 Promote a note to a ticket

1. From a shaping note, the user chooses **Promote to ticket**.
2. A modal opens with:
   - **Ticket title** — prefilled from the note title; required; max 300 chars.
   - **Objective** — prefilled from the note body; editable Markdown; max
     30,000 chars.
   - **Column** — Backlog (default) or Planned.
   - A short “From note: \<title\>” reference; the note is not duplicated in the
     modal.
3. The user confirms. One transaction creates the planning ticket and marks the
   note promoted. There is no intermediate state where the ticket exists but
   the origin link does not.
4. The ticket is created with `kind = 'feature'`, no design request, no worker,
   no run, no workstream, no PM message. It appears on the board immediately.
5. On success the user stays in Notes. The editor becomes read-only and shows
   “Promoted to \<ticket title\>” with an **Open ticket** action. The list item
   gets a `Promoted` pill.
6. The ticket detail shows **From note: \<note title\>** in its Details panel.
   That backlink opens Planning → Notes with the note selected.

What carries over, and what does not:

| Note | Ticket | Rule |
| --- | --- | --- |
| `project_id` | `project_id` | Same project; required and never inferred from another project |
| `title` | `title` | Prefilled, editable once at promotion, then independent |
| `body` | `objective` | Copied as Markdown, editable at promotion, then independent |
| `status = shaping` | `status = backlog/planned` | Chosen in the modal; In Progress is not offered |
| note id | origin link | Stored on the note as `promoted_task_id`; not a tracker field |
| `created_at` | ticket `created_at` | New timestamp for the ticket |
| — | `needs_design` | Always false unless the user sets it later on the ticket |
| — | workstream/run | Never created by promotion |

The copy is deliberate. The note is the in-progress thinking; the ticket is the
agreement. After promotion the note body is frozen as the origin snapshot, so a
later ticket edit cannot rewrite history and a later note edit cannot silently
change the work. There is no live sync in either direction.

The created ticket follows the normal project and tracker path from that point:
if the project has Linear or GitHub Issues configured, the ticket can sync like
any other. Only the note origin link stays local and is never exported.

Promotion is a direct action, not a PM action. A ticket the PM creates through
its normal `create_task` proposal has no note origin; only the explicit note
promotion flow creates that link.

#### Promotion flow options

| Option | Flow | Verdict |
| --- | --- | --- |
| **Direct promote** (recommended) | Note editor → Promote modal → one command creates the ticket and the link | Recommended: one transaction, one deliberate act, no agent involvement |
| **PM-mediated** | “Shape into a ticket” sends the note to the PM; the PM proposes `create_task`; the user approves it | Rejected: the PM-created ticket has no origin, the user waits for a turn, and an agent is placed inside the note boundary |
| **Prefilled New Task dialog** | Open the existing task dialog with note title/body prefilled, then save | Rejected: two steps, easy to save without the link, and the generic dialog cannot express the promotion state |

Direct promote is the only option that keeps the origin link atomic and makes
the note→ticket transition a first-class user action. The PM can still be used
before promotion, through the one-way quote in §5.5.

### 5.4 Archive and restore

1. A `raw` or `shaping` note can be archived from the editor or the note row's
   action menu. No confirmation is required; the action is reversible.
2. Archiving removes the note from the default collection and stores the state
   it came from (`archived_from`).
3. The **Archived** filter lists archived notes read-only with a **Restore**
   action. Restore returns the note to its previous state.
4. A `promoted` note is not archivable in v1. Its ticket is the live artifact
   and the note is the origin record. The promoted banner shows the ticket
   title and its current status, so the note can say “Promoted to Onboarding
   flow · Planned” without becoming a second board.
5. If the linked ticket is deleted, the note returns to `shaping`, the pointer is
   cleared and the note becomes editable again. No orphaned “Promoted” badge is
   left behind.

There is no hard delete in v1. Archive is the discard action; it preserves the
idea for later.

### 5.5 Discuss with PM without making a second chat

The PM conversation remains the only chat. A note never gets its own transcript,
comments, replies, mentions or unread state.

**Discuss with PM** is a one-way convenience:

1. The user clicks it from a raw or shaping note.
2. The Planning view switches to the **Conversation** tab and pre-fills the
   existing composer with a bounded quote:
   `About this note — <title>\n\n<body excerpt>`. The excerpt is capped at
   8,000 characters and ends with an explicit `… (note truncated; open Notes to
   read the rest)` marker when necessary.
3. Nothing is sent. The user can edit or delete the quote, add their actual
   question, and press Send. The PM reply appears in the normal conversation.
4. The PM does not gain a note-write tool, a note list or a background subscription.
   It sees exactly the text the user chose to send, like any other message.
5. The note is unchanged. If the user wants to preserve an outcome, they edit the
   note or promote it; the chat transcript is not copied back automatically.

This keeps the note as the artifact and the PM as the thinking partner, without
pretending every note deserves a conversation.

### 5.6 Edge cases

| Case | Behaviour |
| --- | --- |
| Note belongs to another project | Read and write are rejected server-side; the UI never offers it |
| Two windows edit the same note | Autosave uses a revision check; the later write shows a conflict banner, pauses autosave and keeps the local draft. The user can copy the draft or reload the other version; v1 does not auto-merge. |
| Both title and body are cleared | The update is rejected with an inline “keep a title or a body” error; the last saved text is not lost |
| User clicks Shape, Archive or Promote while autosave is pending | Flush the save first; block the transition if it fails |
| Double-click Promote / retried request | Command idempotency key plus a note-row lock/CAS prevent a second ticket; the unique pointer handles the reverse direction |
| Ticket creation fails | The transaction rolls back; the note stays `shaping` |
| Ticket deleted | Note reverts to `shaping`; link cleared; an open note editor refreshes from the `notes` message and becomes editable |
| Ticket moved to another project | Rejected for a promoted ticket; the note and ticket must stay in the same project |
| Note archived while the tab is open elsewhere | Next refresh removes it from the default list; an open editor switches to read-only |
| PM conversation does not exist yet | Notes work normally; “Discuss with PM” only pre-fills, and sending creates the conversation through the existing flow |
| Very long note | Body is capped at 30,000 chars; list payload carries only an excerpt |
| No harness available | Notes and promotion still work; they do not require a PM or worker harness |

## 6. Note shape and lifecycle

### 6.1 Shape

| Field | Rule |
| --- | --- |
| `title` | Optional in `raw`; required to enter `shaping` and to promote; max 300 chars |
| `body` | Markdown text; max 30,000 chars; may be empty if a title exists |
| `status` | One of `raw`, `shaping`, `promoted`, `archived` |
| `promotedTask` | Present only when promoted; one ticket per note |
| `createdBy` / `updatedBy` | Recorded; both `local-user` until real accounts exist |
| `revision` | Monotonic optimistic-concurrency counter |
| Timestamps | `createdAt`, `updatedAt`, `promotedAt`, `archivedAt` |

There are no tags, folders, due dates, assignees, priority, checklists or custom
fields in v1. The title plus body is the whole idea.

### 6.2 States

| State | Meaning | Editable | Visible by default | Allowed actions |
| --- | --- | --- | --- | --- |
| `raw` | Quick capture; not yet looked at | Yes | Yes | Shape, Archive, Discuss with PM |
| `shaping` | Being refined into something actionable | Yes | Yes | Promote, Archive, Discuss with PM |
| `promoted` | Frozen origin of a planning ticket | No | Yes | Open ticket |
| `archived` | Removed from active work, restorable | No | No (Archived filter) | Restore |

### 6.3 Transitions

| From | Action | To | Guard |
| --- | --- | --- | --- |
| (none) | Create | `raw` | At least one of title/body is non-empty |
| `raw` | Shape | `shaping` | Title is non-empty |
| `shaping` | Promote | `promoted` | Ticket created in the same transaction |
| `raw` | Archive | `archived` | Stores `archived_from = raw` |
| `shaping` | Archive | `archived` | Stores `archived_from = shaping` |
| `archived` | Restore | `archived_from` | Clears archive fields |
| `promoted` | Linked ticket deleted | `shaping` | Pointer cleared by the ticket delete command |

No direct `raw → promoted`, no editing after promotion, no archiving a promoted
note and no hard delete. Invalid transitions are rejected at the command
boundary, not only hidden in the UI.

## 7. Screen inventory

### 7.1 Notes tab in Planning

The app shell keeps the project tabs and the view switch; those are not part of
the Planning header. Inside Planning, the centre gets a fourth tab. When Notes
is active the section header shows `Notes`, the project name and the count of
non-archived notes; PM conversation actions (conversation history, new
conversation, PM settings) are hidden. The PM composer is hidden. The existing
context-panel toggle remains available but the context panel has no Notes view;
notes live only in the main tab.

```text
+--------------------------------------------------------------------------------+
| Project tabs …                                                         [Planning]|
+--------------------------------------------------------------------------------+
| Conversation   Decisions   History   [ Notes ]                                 |
+---------------------------+----------------------------------------------------+
| Notes          [+ New]    |  <title>                              [Shaping]     |
| [Search notes…]           |  Saved just now · updated 2m ago                    |
| All  Raw  Shaping  Promoted  Archived                                            |
|                           |  -------------------------------------------------- |
| > Untitled note           |  body editor                                       |
|   first line of the idea  |                                                    |
|   Raw · 2m                |                                                    |
|                           |                                                    |
| > Onboarding idea         |  -------------------------------------------------- |
|   make the first run…     |  [Promote] [Archive]        [Discuss with PM]       |
+---------------------------+----------------------------------------------------+
| optional existing context panel: Plan / Board / Workers                            |
+--------------------------------------------------------------------------------+
```

**Collection pane**

- Header: “Notes”, count, **New note**.
- Search input scoped to the current project, matching title and body.
- Filter chips: All (non-archived), Raw, Shaping, Promoted, Archived. Default is
  All, sorted by `updated_at` descending.
- List rows: title or derived first line, one-line excerpt, status pill,
  relative update time, promoted-ticket reference when present, and a row action
  menu with **Archive** for raw/shaping notes.
- Empty states: no notes at all; no matches; no archived notes. The first-run
  copy explains the surface: “Capture an idea here. Shape it when it is worth a
  second look, then promote it to a ticket.”
- Loading: row skeleton; never show an editor for a note that has not loaded.
- Error: inline retry, leaving the list usable.

**Editor pane**

- Title field, status pill, saved state, last updated.
- Markdown body editor; Preview toggle using the existing Markdown component.
- Footer actions vary by state:
  - raw: **Shape**, **Archive**, **Discuss with PM**.
  - shaping: **Promote to ticket**, **Archive**, **Discuss with PM**.
  - promoted: read-only banner “Promoted to \<ticket\> · \<status\>” with
    **Open ticket**; no edit controls.
  - archived: **Restore**; read-only banner.
- Empty selection: “Select a note, or start a new one.”
- Dirty/saving/saved/conflict states are visible text, not colour alone.
- The editor fills the available height; the list scrolls independently.

### 7.2 Promote to ticket dialog

- Modal title: “Promote note to ticket”.
- Fields: ticket title, objective (Markdown), column (Backlog/Planned).
- Read-only line: “From note: \<title\>” with status.
- Actions: Cancel, Promote to ticket. Busy state disables both.
- Validation errors stay in the dialog: empty title, over-length, note changed
  since load.
- On success: dialog closes, note becomes promoted, list and ticket board
  refresh, and a dismissible success banner offers **Open ticket**.

### 7.3 Ticket detail — origin panel

- In the existing Details sidebar, add a **From note** row only when the ticket
  was promoted from a note.
- The row reads `fullTask?.originNote`, not the board summary; it appears after
  the single-ticket read completes and is absent while loading or for ordinary
  tickets.
- Value is a button with the note title; clicking opens Planning → Notes with
  that note selected. The backlink sets the planning tab and selected note in
  the UI store before clearing the ticket detail, so the selection survives the
  task page unmounting.
- The note status and current ticket status are text, so the reviewer can tell
  whether the link is still live.
- No note content is duplicated in the ticket detail beyond the objective copy.
- Board cards do not get a new origin badge in v1; the detail page is enough.

### 7.4 Conversation tab — quoted-note state

This is not a new screen. It is the existing PM composer after **Discuss with
PM**:

- The note quote is ordinary editable text in the message box.
- The PM is not auto-asked and the message is not auto-sent.
- No note-specific composer mode, reply threading or message type is added.

### 7.5 Screen-to-component map

| Screen/state | Reuse | New/changed surface |
| --- | --- | --- |
| Planning tabs | Existing `.tabs-strip` pattern and tab state | Add `notes`; allow Notes without a PM conversation |
| Collection | Existing list/row styling | New `NotesCollection` |
| Editor | Existing form/Markdown patterns | New `NoteEditor` |
| Promote | Existing modal pattern | New `PromoteNoteDialog` |
| Ticket origin | Existing task-page Details list | `originNote` read-model field plus one row |
| Discuss with PM | Existing composer and `setDraft` path | Pre-fill helper only |
| Archived | Collection filter | No separate route |

### 7.6 Accessibility and keyboard

- Tabs are a real tablist with `aria-selected`. The existing `.tabs-strip` is
  currently a `<nav>` with `data-active`; this work upgrades its semantics for
  all four Planning tabs rather than adding an inconsistent pattern. The active
  note in the list uses `aria-current`.
- All actions are buttons, not clickable divs; focus is visible.
- Status uses text as well as colour.
- Creating a note moves focus to the title (or body) field; archiving returns
  focus to the list.
- `Cmd/Ctrl+S` flushes the autosave even though saving is automatic.
- Escape closes the promotion dialog without promoting.
- The editor and list remain usable at narrow widths: the collection collapses
  to a selector when the pane is too narrow for two columns.

## 8. Rough data model

### 8.1 `project_notes`

A new project-scoped table. Notes are never stored on projects, tickets or PM
conversations. The SQL below is the proposed shape for the implementation
worker, not a migration this scope applies.

```sql
create table if not exists project_notes (
  id                text primary key,
  project_id        text not null references projects(id) on delete cascade,
  title             text not null default '',
  body              text not null default '',
  status            text not null default 'raw',
  promoted_task_id  text references project_tasks(id) on delete set null,
  promoted_at       timestamptz,
  archived_at       timestamptz,
  archived_from     text,
  revision          integer not null default 1,
  created_by        text not null default 'local-user',
  updated_by        text not null default 'local-user',
  created_at        timestamptz not null default now(),
  updated_at        timestamptz not null default now(),
  check (status in ('raw', 'shaping', 'promoted', 'archived')),
  check (archived_from is null or archived_from in ('raw', 'shaping')),
  check (title <> '' or body <> '')
);

create index if not exists project_notes_project_updated_idx
  on project_notes (project_id, updated_at desc);
create index if not exists project_notes_project_status_idx
  on project_notes (project_id, status, updated_at desc);
create unique index if not exists project_notes_promoted_task_idx
  on project_notes (promoted_task_id)
  where promoted_task_id is not null;
```

Notes on the model:

- `project_id` is the ownership boundary. There is no move command.
- `promoted_task_id` is the single source of truth for the origin link. The
  ticket read model joins through it; the ticket row is not modified.
- The partial unique index enforces one note per ticket (the reverse direction).
  One ticket per note comes from the promotion transaction's row lock/status
  guard, not from this index.
- The invariant is “promoted implies a pointer”. The normal delete path updates
  the note before deleting the ticket. Because the FK uses `on delete set null`
  as a defensive fallback (and project deletion must still cascade), a boot-time
  repair normalizes any promoted note with a null pointer back to `shaping` and
  clears `promoted_at`. No DB check is added, because it would make legitimate
  project cascades fragile.
- `promoted_at` and `archived_at` are set and cleared by the lifecycle commands.
- `archived_from` exists so restore is honest about the prior state.
- `revision` protects against two windows silently overwriting each other.
- `created_by`/`updated_by` are future audit columns only. V1 writes
  `local-user`, never shows them in the UI and never authorizes on them; the API
  remains single-user.
- No `project_task_id` column is added to tickets. Deleting a ticket is handled
  by the existing delete command clearing the note pointer in the same
  transaction, with `on delete set null` as a last-resort safety net.

### 8.2 Read models

`ProjectNoteSummary` (collection payload, no body):

```ts
{
  id: string;
  projectId: string;
  title: string;            // may be empty for a raw note
  excerpt: string;          // plain-text excerpt of body
  status: "raw" | "shaping" | "promoted" | "archived";
  promotedTask: { id: string; title: string; status: ProjectTaskStatus } | null;
  revision: number;
  createdAt: string;
  updatedAt: string;
  promotedAt: string | null;
  archivedAt: string | null;
}
```

`ProjectNoteView` (editor payload) adds:

```ts
{
  body: string;
  archivedFrom: "raw" | "shaping" | null;
  createdBy: string;
  updatedBy: string;
}
```

`ProjectTaskView` gets one nullable field:

```ts
originNote: { id: string; title: string; status: ProjectNoteStatus } | null;
```

It is loaded by the single-ticket endpoint (and by any future ticket detail
read), not by the board list. `ProjectTaskSummary` must omit `originNote` in
addition to `objective` and `designSpec`, so the board payload and its type stay
honest about not containing note joins. The join also matches
`project_notes.project_id` to the ticket's project, so a corrupted cross-project
pointer is never rendered as a live origin link.

### 8.3 Commands

All writes go through the existing `POST /api/commands` path and its
idempotency key. Every note command carries `projectId`, verifies that the note
belongs to that project, and has no field for moving it.

| Command | Payload (summary) | Result |
| --- | --- | --- |
| `projectNote.create` | `projectId`, optional `title`, `body` | `{ note }` in `raw` |
| `projectNote.update` | `projectId`, `noteId`, optional `title`, `body`, `expectedRevision` | `{ note }`; stale revision is a conflict error |
| `projectNote.shape` | `projectId`, `noteId`, `expectedRevision` | `{ note }` in `shaping`; requires title |
| `projectNote.archive` | `projectId`, `noteId`, `expectedRevision` | `{ note }` in `archived`; remembers prior state |
| `projectNote.restore` | `projectId`, `noteId`, `expectedRevision` | `{ note }` back in `archivedFrom` |
| `projectNote.promote` | `projectId`, `noteId`, `expectedRevision`, ticket `title`, `objective`, `status` (`backlog`/`planned`) | `{ note, task }`; atomic |

Rules enforced in the command path:

- `create` requires a non-whitespace title or body.
- `update` is allowed only in `raw` or `shaping`; a note must always keep at
  least one non-empty title or body. A shaping note may temporarily have an
  empty title while it is being edited, but `shape` and `promote` require one.
- Every content update and transition checks `expectedRevision` and the current
  status in the same write, so a stale client or a concurrent transition cannot
  overwrite the newer state.
- `shape` only from `raw` and only with a non-empty title.
- `archive` only from `raw` or `shaping`; `restore` only from `archived`.
- `promote` only from `shaping`; it creates a feature ticket in the chosen
  Backlog/Planned column, sets the note to `promoted`, writes
  `promoted_task_id`/`promoted_at`, and increments the revision. It does not
  start a worker, create a design ticket, create a PM message, or call the
  engineering `task.create` path.
- Promotion locks the note row for the transaction (or performs an equivalent
  compare-and-swap on `status`/`revision`) before inserting the ticket. A
  concurrent second promotion therefore loses with a conflict instead of
  creating an orphan ticket. The unique partial index handles the reverse case:
  two notes cannot point at one ticket.
- `projectTask.update` rejects a change of `project_id` for a ticket that has an
  origin note; moving the ticket would break the one-project boundary.
- `projectTask.delete` clears the matching note pointer and returns a promoted
  note to `shaping` in the same transaction.

Promotion should reuse the existing ticket insertion mechanics (next sort order,
feature kind, no worker) rather than inventing a second ticket shape. The
300-char title and 30,000-char objective caps are a new promotion policy that
matches the note limits and the PM's `create_task` action; `projectTask.create`
itself does not currently enforce them. The implementation may extract a
transaction-safe insert helper; that is a worker-level decomposition detail, not
a scope decision.

### 8.4 Read endpoints

| Endpoint | Purpose |
| --- | --- |
| `GET /api/projects/:projectId/notes` | Summaries; query `status`, `q`, `includeArchived` |
| `GET /api/projects/:projectId/notes/:noteId` | Full note for the editor |
| `GET /api/project-tasks/:id` | Existing endpoint, extended with `originNote` |

The collection defaults to non-archived notes. `q` is a case-insensitive match
on title and body, scoped to the project. No endpoint lists notes across
projects.

### 8.5 Change notification

Note mutations emit a small `{ kind: "notes", projectId }` bus message so other
open windows refresh the collection. Promotion additionally emits the existing
`board` message so the ticket appears on the board. Deleting a ticket that
reverts a note emits `notes` as well. The server's `StreamMessage` union and the
web store's SSE switch both gain the `notes` kind; this is a client refresh
signal, not a new server-to-worker protocol.

### 8.6 Migration

- Add `project_notes` and its indexes to the base schema and to the idempotent
  migration list, following the existing `create table if not exists` pattern.
- Add the boot-time repair that returns a promoted note with no pointer to
  `shaping`; it is idempotent and only touches an invalid row.
- No data backfill and no existing columns change.
- The API boots against an existing PGlite database without losing notes or
  tickets.

## 9. Who can edit and refine

Autopilot is still a single-user, local-first API. There is no account system,
project membership or per-note ACL. “Who” therefore means the local user versus
an agent, not multiple humans.

| Actor | Create | Edit/shape | Promote | Archive/restore | Read |
| --- | --- | --- | --- | --- | --- |
| Local user (`local-user`) | Yes | Yes | Yes | Yes | All notes in the selected project |
| PM agent | No | No | No | No | Only text the user quotes into a message |
| Engineering worker | No | No | No | No | The ticket objective copy, if promoted |
| Another project | No | No | No | No | No |
| Future collaborator | Not in v1 | Not in v1 | Not in v1 | Not in v1 | Not in v1 |

The boundary is enforced in the command and read routes, not only by hiding
buttons. The PM's tool allowlist does not gain a `notes` tool; the worker
protocol is unchanged. A user can still paste note text into a PM message, but
that is user-authored content in the one conversation, not an agent capability.

## 10. Relationship to the PM conversation

The Notes tab lives beside the conversation because shaping is often a
conversation, not because notes are messages.

- **One chat.** Conversation, Decisions and History remain the PM's surfaces.
  Notes has no composer, transcript, reply box or unread indicator.
- **No second history.** Note changes do not enter planning history. Planning
  history stays about PM turns, proposals and plan updates.
- **Explicit handoff.** The only bridge is the user pressing **Discuss with PM**,
  which pre-fills a normal message. It never sends automatically and never
  creates a note-linked thread.
- **No automatic context.** The PM does not receive all notes as context and
  cannot query them. If a note matters, the user sends it. Once a note is
  promoted, the ticket objective is ordinary project context that the PM can
  read like any ticket; the note record and its history remain out of reach.
- **No agent mutation.** The PM cannot shape, promote, archive or delete a note.
  Promotion is a human action on the ticket side of the boundary.
- **Adjacent, not entangled.** The Notes tab works with no PM conversation and
  no available PM harness. Switching to Notes does not stop, start or alter a PM
  turn.

A useful test for the boundary: if the Notes tab were removed, the PM
conversation would lose no state; if the PM conversation were removed, the notes
and their ticket links would still be complete. That is the intended
independence.

## 11. V1 non-goals

- **No cross-project notes, sharing or public links.** A note belongs to exactly
  one project, forever.
- **No wiki or docs replacement.** No nested pages, backlinks, graph view,
  templates, publishing, or knowledge base.
- **No second chat.** No note comments, mentions, threads, replies, DMs or
  per-note conversation.
- **No autonomous agents acting on notes.** No PM note tools, no note
  summarisation jobs, no auto-shaping, auto-promotion or auto-archive.
- **No rich text, attachments, images or embeds.** Markdown text only.
- **No tags, folders, pins, priorities, due dates or reminders.**
- **No note version history or diffs.** `revision` is for conflict detection,
  not a visible history.
- **No promotion into an existing ticket and no multiple tickets per note.**
  V1 creates exactly one new ticket from one note.
- **No bidirectional sync.** The ticket objective is a copy; editing the ticket
  does not update the note, and a promoted note is read-only.
- **No tracker export of the origin link.** The note-to-ticket link stays local
  even when the ticket syncs to Linear or GitHub Issues.
- **No auto-archive when the ticket is done.** The promoted note remains the
  origin record.
- **No hard delete.** Archive is the discard action.
- **No multi-user permissions, assignments or notifications.** In particular, a
  note never raises an attention item.
- **No global note search or command-palette capture.** Search is project-local.
- **No URL-addressable note deep links.** The ticket backlink uses in-app
  navigation; the workbench has no note router in v1.
- **No new top-level workbench view, bottom sheet or mobile-specific surface.**
- **No worker start from promotion.** Spawning remains a separate ticket action.

## 12. Open decisions

The recommendation is complete enough to implement, but these are the decisions
worth confirming at approval. The proposed defaults apply unless overruled.

| # | Decision | Proposed default | Why it matters |
| --- | --- | --- | --- |
| 1 | Promote into an existing ticket | No in v1; always create a new ticket | Keeps promotion atomic and the one-to-one origin unambiguous |
| 2 | Note-to-ticket cardinality | One note → one ticket; one ticket has at most one origin note | Matches the unique pointer and the “origin” label |
| 3 | Autosave vs explicit Save | Autosave after a short pause and on blur; `Cmd/Ctrl+S` flushes | Fits quick capture; revision guard covers two windows |
| 4 | PM access to notes | No automatic access; only the user-quoted message | Preserves the one-chat boundary and agent non-action |
| 5 | Archive a promoted note | No; the ticket is the live artifact and the note is the origin | Avoids losing the link or implying the work is gone |
| 6 | Hard delete | No; archive only | Prevents accidental loss of rough material |
| 7 | Tags / attachments / note folders | No in v1 | Keeps the object and the screen small |
| 8 | Multi-user permissions | No in v1; record actor columns for later | Real accounts are a platform-wide concern, not a notes feature |

If an answer changes #1 or #2, the data model and promotion command need rework
before implementation. #3, #5, #6 and #7 stay inside the same table and UI. #4
would add a scoped read tool for the PM and is the boundary decision to make
explicitly; #8 is a platform-wide identity concern rather than a notes one.

## 13. Implementation acceptance criteria

After approval, the implementation should demonstrate:

- [ ] A project-scoped Notes tab is reachable from Planning in at most two
      actions, and works with zero PM conversations.
- [ ] A note can be created, autosaved, reopened after reload, and archived and
      restored without losing text.
- [ ] The four states and their transitions are enforced server-side; an invalid
      transition returns a clear error.
- [ ] Promotion creates exactly one feature ticket, in Backlog or Planned, with
      the note title/body copied and an atomic origin link; no worker, run,
      design ticket or PM message is created.
- [ ] The ticket detail shows **From note** and navigates back to the selected
      note; the note shows **Open ticket**.
- [ ] Deleting the ticket returns the note to `shaping`, clears the link and
      emits a `notes` refresh to other windows.
- [ ] A promoted ticket cannot be moved to another project.
- [ ] Boot repair normalizes a promoted note with no pointer without touching
      valid notes.
- [ ] The collection and editor are project-scoped; a note from another project
      cannot be read or mutated even by ID.
- [ ] Search covers title and body but never crosses projects; archived notes are
      hidden by default.
- [ ] “Discuss with PM” only pre-fills the composer, never sends, and creates no
      note-specific chat state.
- [ ] The PM tool allowlist and worker protocol contain no note mutation path.
- [ ] Keyboard and screen-reader access works for tabs, list selection, editing,
      promotion and restore.
- [ ] Tests cover command validation, lifecycle, promotion atomicity/idempotency,
      ticket deletion, project isolation, and the web flows above.

## 14. Risks and trade-offs

| Risk | Mitigation |
| --- | --- |
| Planning tab refactor breaks the conversation flow | Keep Conversation/Decisions/History behaviour unchanged; Notes is a conditional centre-pane branch with no PM state |
| Autosave races or last-write-wins data loss | Revision check on every update; conflict banner; flush before promotion |
| Promotion creates a half-linked note/ticket | Single database transaction plus note row lock/revision guard and idempotency key; the unique pointer prevents reverse collisions |
| Note and ticket drift after promotion | Expected; the note is frozen as the origin snapshot. Show the ticket title/status and the note's promotion time |
| Notes become a second chat | No composer, comments or per-note history; one-way quote into the existing PM conversation |
| Cross-project leakage | Project ID on every route and command; tests for cross-project read and write |
| Collection slows down with long notes | List returns excerpts only; full body is loaded on selection |
| The tab is hard to discover | Clear fourth tab label beside the existing Planning tabs; empty state explains the feature |
| Empty notes clutter the list | New-note draft is discarded until non-empty; archive is one action |
| Users expect docs/wiki features | Explicit non-goals and “input layer, not wiki” copy in the empty state |

## 15. Review and approval

This proposal is ready for scope review. The pinned design direction is not
reopened: the recommendation is the approved **Notes as a Planning tab** option.
The review is about whether the lifecycle, promotion contract, data model and
non-goals are the right v1.

Review checklist:

- [ ] Confirm the Notes tab placement and the collection/editor layout.
- [ ] Confirm the `raw → shaping → promoted` path and archive/restore behaviour.
- [ ] Confirm that promotion creates a new ticket, copies title/body, and keeps
      the origin link only locally.
- [ ] Confirm the single-user editing boundary and the explicit “no agent writes”
      rule.
- [ ] Confirm the one-way PM handoff and that notes never become a second chat.
- [ ] Confirm the open decisions in §12 or overrule them.
- [ ] Approve the scope so implementation can begin.

No code, schema, API or UI change is included in this proposal. Once approved,
the implementation worker owns the technical decomposition and the build.
