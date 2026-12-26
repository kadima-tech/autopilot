# Project page

The Projects screen is the portfolio: the Head of Product conversation, All projects by stage, and each project. A project's page shows its stage, counters (active workstreams, planning tasks, repositories, last activity), default-branch CI, recent work and planning tasks, with shortcuts to New task, Project manager, Board, Settings and Engineering.

## Sub-features

- `portfolio` lists projects with their stage under `Projects`.
- `project-overview` shows a project's counters, CI, recent work and tickets.
- `project-new` creates a project from `+ New project`.

## How to get to it (user POV)

- The home icon in the left rail, or start the app with `--screen projects`.
- Choose a project in the Projects list or the ⌘K palette.

## Driving it with verify.mjs

Preconditions:

- Baseline instance.

- **Portfolio.** Run `node $V shot <name> projects.png --screen projects`. The capture shows `+ New project`, `Head of Product`, `All projects · 1 project by stage`, and `Notes API · Active` under `Projects 1`.
- **Overview after changes.** After the planning-board precondition (one ticket), run the palette journey. `palette.opened.png` shows `1 PLANNING TASKS`, `1 REPOSITORIES`, `notes-api` with `CI is not configured`, and the ticket under `Planning tasks`.
- **Second view.** `node $V api <name> GET /api/projects` lists `proj_notes` with the same name and stage.

## Gotchas

- A `--screen projects` shot on an instance that has opened a project tab shows that project, not the portfolio. Use a fresh instance for the portfolio view.
- `0 computers online` and `Auto-routing unavailable` in the status bar are expected without `--worker`.
