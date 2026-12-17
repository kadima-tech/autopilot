# Quick capture

Quick capture lets a user jot a note from any screen without choosing a project. The note is accepted at once and routed in the background; with a single project it is filed there and appears under that project's Planning → Notes.

## Sub-features

- `capture-open` opens the Capture a note dialog from the keyboard or the top bar.
- `capture-file` files the typed note with Return.
- `capture-route` routes the note to a project (by content, or by an inline `#project`).
- `capture-close` closes the dialog with Escape without filing.

## How to get to it (user POV)

- Press ⌘⇧M on any screen.
- Choose `Capture` in the top bar, right of `Find anything…`.
- Choose `Capture a note` in the ⌘K palette.

## Driving it with verify.mjs

Preconditions:

- Baseline instance; `node $V api <name> GET /api/note-captures` lists no capture with the journey's text.

- **Open, type, file, read back.** Run `node $V drive <name> .claude/skills/verify/journeys/quick-capture.jsonl`. `quick-capture.typed.png` shows the `Capture a note` dialog with `Verify note: export button is missing` in its field and the hint `Return captures · Shift+Return adds a line · #project routes explicitly`.
- **Proof of storage.** `quick-capture.after.json` has one more capture than `quick-capture.before.json`, with `body` equal to the typed text, `status: "filed"`, `projectId: "proj_notes"` and a `projectNoteId`.
- **Second view.** Run `node $V api <name> GET /api/projects/proj_notes/notes` and find a note with that body.

## Gotchas

- Shift+Return adds a line; only Return files.
- With one project the route is always that project (`reason: "Only one project is available."`). To prove ambiguous routing, create a second project first with `project.create`; the capture then waits for a choice.
- `Auto-routing unavailable` in the status bar is about task harness routing, not capture routing; captures still file.
