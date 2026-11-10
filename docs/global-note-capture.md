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
- An in-app toast that names the destination and opens the note in one action.

## Global mount points

| Surface | File | Notes |
| --- | --- | --- |
| Capture control | `apps/web/src/App.tsx` (`topbar`) | Always rendered, on every view. |
| Keyboard shortcut | `apps/web/src/App.tsx` | `⌘⇧M` / `Ctrl+Shift+M` toggles capture. Escape closes the panel too. |
| Command palette | `apps/web/src/components/CommandPalette.tsx` | "Capture a note" action. |
| Capture panel | `apps/web/src/components/CaptureWorkspace.tsx` | Quick capture plus the persisted routing list, retry, choose-project and move controls. |
| Route toast | `apps/web/src/components/CaptureNotice.tsx` | Mounted beside the other global dialogs in `App.tsx`. |
| Client state | `apps/web/src/lib/store.ts` | `noteCaptures`, `captureOpen`, `captureNotice`; SSE `note-capture` / `note-captures`. |
| Server service | `apps/api/src/domain/note-capture.ts` | Intake, deterministic router, async processing, recovery. |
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
`route_confidence`, `route_shorthand`) and on the intake row. Opening the note
shows the provenance in the capture tray ("Routed by #…", "Inferred from note
content · 80% confidence", or "Filed by you"). `ProjectNoteView.routing` carries
the same values to the per-project editor without changing its payload shape for
older notes.

## Background and persistence

`note.capture` inserts a `pending` row and returns immediately. The service
schedules routing on the next turn, then writes the project note and the filed
state in one transaction. `note_captures` is the source of truth for pending /
filed / failed / needs-project, so a reload sees the same state. On boot,
`NoteCaptureService.recover()` re-queues any row left `pending` by a restart.
A failed row keeps its body and can be retried; a `needs_project` row can be
resolved to a chosen project.

## Notification and correction path

- **Filed:** toast "Filed to \<project\>" with **Open note**, which switches to
  Planning → Notes in that project. The same row is in the capture panel.
- **Failed:** toast names the reason; **Retry** re-runs the router. The body is
  still in the intake row.
- **Needs a project:** toast asks which project; **Choose project** opens the
  panel with candidate buttons and a project select. Filing there uses the
  `manual` basis.
- **Wrong destination:** a filed row has **Move**, which calls
  `projectNote.transfer`. The note keeps body, author and capture time, the
  source project stops listing it, the target lists it, the revision advances
  and `project_note_transfers` records from/to/actor. The capture row follows
  the note so the tray does not claim the old project. A promoted note cannot
  move, because its ticket and origin link belong to one project.

## What the refinement PR should know

- Existing note commands and the per-project Notes tab are untouched. New
  fields on `ProjectNoteView` are optional (`capturedVia`, `routing`,
  `transfers`); notes created in-project have `routing: null` and no transfers.
- `project_notes` gained only nullable columns; `note_captures` is a new intake
  table, not a second note store. Once filed, `project_notes` is canonical.
- `projectNote.transfer` is new and rejects `promoted` notes.
- The PM chat/proposal/message surface was not changed.

## Verification

- `pnpm typecheck` — pass (contracts, api, web, desktop, runtime-agent).
- `pnpm test` — pass: 38 runtime-agent, 287 API, 12 desktop, 158 web.
- Focused: `node --import tsx --test src/domain/note-capture.test.ts`,
  `node --import tsx --test src/domain/schema-boot.test.ts`,
  `npx tsx --test test/capture.test.tsx` — pass.

Tests cover shorthand routing, inferred routing, unknown and ambiguous
shorthand, pending/filed/failed persistence and restart recovery, notification
copy, and transfer (content/author/capture-time preservation, source removal,
target listing, both-project invalidation and promoted-note rejection).
