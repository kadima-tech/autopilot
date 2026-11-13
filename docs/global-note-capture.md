# Global note capture — hand-off

This is the implementation note for task `ptask_00977f2e51`: capture a rough note
anywhere and route it to the right project. It records the mount points, the
inference basis and the correction path so the running notes-refinement
workstream (`ws_3d8b78e649`) can merge without rebuilding.

## What is new

- One global entry point in the app shell. There is no project picker at
  capture time.
- A durable intake row (`note_captures`) and asynchronous router. The accepted
  note is visible as `pending`, then `filed` with its destination or `failed`
  with a readable reason. `needs_project` is the "ask the user" state.
- The note content still lands in the existing `project_notes` table. Global
  capture only adds nullable routing/provenance columns there; it does not
  change the note lifecycle, commands or per-project notes UI.
- A transfer command and an append-only `project_note_transfers` audit table.
- One-field quick capture (Return submits, Shift+Return adds a line). There is
  no title form, project picker or recent-captures list.
- A persistent bottom-right prompt for notes the router could not place, with a
  dedicated resolve modal. The prompt stays until the note is filed or retried.
- A filed-note toast that names the destination and opens the note in one action.

## Global mount points

| Surface | File | Notes |
| --- | --- | --- |
| Capture control | `apps/native/engineering/src/capture.rs` (`trigger`) | Always in the top bar, on every screen, with the awaiting count. |
| Keyboard shortcut | `apps/native/engineering/src/capture.rs` | `⌘⇧M` toggles capture. Escape closes the panel too. |
| Command palette | `apps/native/engineering/src/palette.rs` | "Capture a note" action. |
| Quick capture modal | `apps/native/engineering/src/capture.rs` | One free-text field and one button; Return submits, Shift+Return adds a line. |
| Persistent unresolved prompt | `apps/native/engineering/src/capture.rs` | Bottom-right, no dismiss; disappears only when the note is resolved. |
| Dedicated resolve modal | `apps/native/engineering/src/capture.rs` | Lists only notes that still lack a destination, with candidate/project choice and retry. |
| Filed toast | `apps/native/engineering/src/capture.rs` | Names the destination, opens the note in one action, auto-dismisses. |
| Client state | `autopilot_shared::capture`, `autopilot_shared::stream` | `NoteCapture` list and the SSE `note-capture` / `note-captures` messages. |
| Server service | `apps/api/src/domain/note-capture.ts` | Intake, deterministic router, async processing, recovery. |
| Transfer/provenance | `apps/api/src/domain/note-transfer.ts` | Move transaction, transfer history and the enriched note view. |
| HTTP/commands | `apps/api/src/routes.ts`, `apps/api/src/domain/commands.ts` | `GET /api/note-captures`, `note.capture*`, `projectNote.transfer`. |
| Persistence | `apps/api/src/db/schema.ts` | `note_captures`, `project_note_transfers`, additive `project_notes` columns. |

## Inference basis and confidence

**No model call is used, and no model capability is assumed.** The router is a
deterministic lexical scorer over data already in the database. This was chosen
deliberately: the repository has harness/model routing for agent work, but not a
configured "note classifier" capability, and a routing decision the user cannot
explain is worse than asking.

1. **`#shorthand` is authoritative.** A token such as `#mobile-app` is matched
   against each project's slug, name and repository names (normalised, whole-word
   tolerant so `#onboarding` can match `onboarding-flow`).
   - exactly one match → filed, basis `shorthand`, confidence `1`.
   - zero matches → `needs_project`, reason names the unknown token.
   - more than one match → `needs_project`; a shorthand collision is never
     broken by a guess.
2. **Content inference** (no shorthand) scores project name/slug phrases
   strongest, then repository names, then shared words from the description and
   organisation. A note is filed only when the top score is at least
   `MIN_ROUTE_SCORE` (3) **and** it leads the runner-up by
   `MIN_ROUTE_CONFIDENCE` (0.5, i.e. the top score is at least twice the second).
3. **No match / weak or tied match** → `needs_project` with candidates and a
   human reason. Zero projects → `failed` with a recoverable reason.
4. **One project only** → filed to it, because there is no choice to get wrong.

The decision is recorded on the note itself (`route_basis`,
`route_confidence`, `route_shorthand`) and on the intake row. The resolve modal
shows the provenance ("#unknown did not resolve", "Inferred from note content ·
80% confidence", or "Filed by you"). `ProjectNoteView.routing` carries the same
values to the per-project editor without changing its payload shape for older
notes.

## Background and persistence

`note.capture` inserts a `pending` row and returns immediately. The service
schedules routing on the next turn, then writes the project note and the filed
state in one transaction. `note_captures` is the source of truth for pending /
filed / failed / needs-project, so a reload sees the same state. On boot,
`NoteCaptureService.recover()` re-queues any row left `pending` by a restart.
A failed row keeps its body and can be retried; a `needs_project` row can be
resolved to a chosen project.

## Notification and correction path

- **Filed:** transient toast "Filed to \<project\>" with **Open note**, which
  switches to Planning → Notes in that project.
- **Needs a project or failed:** a persistent bottom-right prompt says Autopilot
  couldn't place the note and offers **Choose project**. It has no dismiss
  action and survives a reload; it disappears when the note is filed or retried
  successfully.
- **Dedicated resolve modal:** opened from that prompt. It shows only the
  unresolved/failed captures with the reason, optional content-based
  suggestions, an explicit project select (no implicit default) and **File
  note**; failed captures also offer **Retry**. Filing uses the `manual` basis.
- **Wrong destination:** the per-project note editor has **Move to project…**
  for a raw or shaping note. It calls `projectNote.transfer`; the note keeps
  body, author and capture time, the source project stops listing it, the
  target lists it, the revision advances and `project_note_transfers` records
  from/to/actor. The linked capture row follows the note. A promoted note
  cannot move, because its ticket and origin link belong to one project.

## What the refinement PR should know

- The refinement PR (#99) merged while this branch was open. Its note model
  changes were taken as the base: `project_note_tickets`, dismissed notes and
  the refinement commands coexist with capture. The overlap was resolved in
  this worktree and a three-way merge of every shared file against current
  `origin/main` is clean.
- Existing note commands and the per-project Notes tab are unchanged except
  for the additive **Move to project…** action. New fields on
  `ProjectNoteView` are optional (`capturedVia`, `routing`, `transfers`); notes
  created in-project have `routing: null` and no transfers.
- `project_notes` gained only nullable columns; `note_captures` is a new intake
  table, not a second note store. Once filed, `project_notes` is canonical.
- `projectNote.transfer` is new and rejects promoted notes and notes linked to
  tickets (`project_note_tickets`), because those tickets belong to the source
  project.
- The PM chat/proposal/message surface was not changed.

## Verification

- `pnpm typecheck` — pass (contracts, api, desktop, runtime-agent).
- `pnpm test` — pass for contracts, runtime-agent, API and desktop; the web suite was removed with its client.
- Merge with current `origin/main`: every file changed by both this branch and
  the refinement PR was resolved in the worktree; a three-way `git merge-file`
  of each shared file against `origin/main` exits clean with no conflict
  markers.
- Focused: `node --import tsx --test src/domain/note-capture.test.ts`,
  `node --import tsx --test src/domain/schema-boot.test.ts`,
  `npx tsx --test test/capture.test.tsx test/notes.test.tsx` — pass.

Tests cover shorthand routing, inferred routing, unknown and ambiguous
shorthand, pending/filed/failed persistence and restart recovery, the one-field
quick modal and Return/Shift+Return behaviour, persistent prompt and dedicated
resolve modal, notification copy, and transfer (content/author/capture-time
preservation, source removal, target listing, editor move action, both-project
invalidation and promoted-note rejection).
