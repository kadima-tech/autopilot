# Autopilot verification map

The maintained source for verifying Autopilot's user-facing behaviour in the native app. Read this index before driving, then use the matching feature file as the recipe. `V` below is `.claude/skills/verify/scripts/verify.mjs`; every command runs from the repo root.

## Baseline preconditions

- An instance started by this run: `node $V up <name>` (background), ready line seen, `node $V doctor <name>` exits 0.
- The seed: one project, `Notes API` (`proj_notes`), with one repository `notes-api`, no tickets, no workstreams, no notes, `0 computers online` (no `--worker`).
- Never drive an instance this run did not start, or the user's stack on port 3001.

## Driving conventions

- Reach a screen with `show` steps or `shot` flags, open overlays with their shortcut, and type with `text`. Use a `click` only where a file says no other handle exists, and capture right after it so a missed click shows.
- Journeys in `../journeys/` are the proven scripts; the feature files name them.
- Create preconditions with `node $V command <name> …`. Never use a command to stand in for the user action being verified.
- The app starts in the new layout. Add `--shell classic` to drive the classic one; the flag is saved in the instance's state like the user's own choice.
- Navigation state persists per instance. When a journey needs a fixed start, use a fresh instance name.

## Proof and skip reporting

- Capture the open or typed state before the action, and the result after it.
- Prove what was stored with an `api` step after the action, saved next to the captures.
- Cite the feature id and the entry point used with every artifact.
- Report an entry point you could not reach with the command tried and the unmet precondition. Do not report it as verified through a different entry point.

## Feature entry contract

Each feature file has an H1 title and one paragraph on the user-visible behaviour, then exactly four H2 sections in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with verify.mjs` (starting with `Preconditions:`), `Gotchas`.

## Features

- [Quick capture](./quick-capture.md): file a rough note from anywhere and see it routed to a project.
- [New task](./new-task.md): start a workstream from the New task dialog.
- [Search palette](./search-palette.md): find and open a project or workstream from ⌘K.
- [Planning board](./planning-board.md): see planning tickets in their status columns.
- [Project page](./project-page.md): the portfolio and a project's overview with its counts, tickets and work.
