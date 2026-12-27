# Planning board

The planning board shows a project's tickets (planning tasks) in Backlog, Planned, In Progress, In Review and Done columns, with view filters (Everyone, My work, Ready to pick up) and a text filter. Creating a ticket records intent only; it starts no agent.

## Sub-features

- `board-columns` shows each ticket in the column for its status, with counts.
- `board-filter` narrows tickets by view or by text.
- `board-new-task` creates a ticket from `+ New task` or a column's `+`.

## How to get to it (user POV)

- Open a project, then the `Board` tab in the top bar (in the classic layout, Planning's own `Board` tab).
- Choose `Board` or `Open board` on a project page.

## Driving it with verify.mjs

Preconditions:

- Baseline instance with one ticket: `node $V command <name> projectTask.create '{"projectId":"proj_notes","title":"Verify ticket: add CSV export","status":"planned"}'`.
- The Notes API project is open (run the palette journey first on the same instance, or start the app on that project).

- **Open the board.** Run `node $V drive <name> .claude/skills/verify/journeys/board.jsonl`. `board.png` shows `Planning board`, `1 task across 1 project`, and the ticket card in `Planned 1` with `not started` and `No changes yet`.
- **Second view.** `node $V api <name> GET "/api/project-tasks?projectId=proj_notes"` lists the ticket with `status: "planned"`.

## Gotchas

- `--screen planning` opens Planning on its Conversation tab. The Board tab has no route, flag or shortcut, so the journey clicks it at window point (530, 31); if the layout moves, `board.png` shows the wrong tab: find the tab in a fresh capture (pixels ÷ 2) and update the journey.
- Without an open project, Planning has no project to show.
- A task created from New task also adds a ticket (`in_progress`), so after the New task journey the board shows two tickets.
