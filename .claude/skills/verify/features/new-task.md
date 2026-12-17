# New task

New task starts work: the user gives a title (and optionally an objective, risk and harness) and Autopilot creates a workstream on the current project, which a worker then picks up. Without a worker the workstream waits as queued.

## Sub-features

- `task-open` opens the New task dialog with focus in Title.
- `task-create` creates the workstream with ⌘Return or `Create task`.
- `task-cancel` closes the dialog with Escape or `Cancel` without creating anything.
- `task-options` sets objective, risk and harness before creating.

## How to get to it (user POV)

- Press ⌘N on Engineering or Projects (on Design it opens New design; on Planning it does nothing).
- Choose `+ New task` at the top of Engineering's sidebar, or on a project page.
- Choose `New task` in the ⌘K palette.
- Start the app with `--open-new-task`.

## Driving it with verify.mjs

Preconditions:

- Baseline instance; `node $V api <name> GET /api/snapshot` has no workstream titled `Verify task: add a health endpoint`.

- **Open, type, create, read back.** Run `node $V drive <name> .claude/skills/verify/journeys/new-task.jsonl`. `new-task.typed.png` shows the `New task` dialog with the title typed, `Risk: Low`, `Harness: Auto — route to a detected harness` and `Repository notes-api`.
- **Proof of storage.** `new-task.snapshot.json` lists a workstream with that title and `status: "queued"` on `proj_notes`.
- **Second view.** `node $V shot <name> ws.png --screen engineering --workstream <ws id from the snapshot>` shows it selected in Engineering.
- **Dialog only.** `node $V shot <name> new-task.png --open-new-task` captures the empty dialog.

## Gotchas

- Plain Return in Title does not create the task; ⌘Return does. Return in Objective adds a line.
- ⌘N on Planning does nothing; `show` Engineering first, as the journey does.
- Without `--worker` the workstream stays queued and no agent runs. With `--worker` a real harness may start a coding run.
