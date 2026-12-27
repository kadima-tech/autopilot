# Search palette

The search palette finds anything by name: New task, Capture a note, All Work, Projects overview, every project and every workstream. Choosing a project opens its tab and page; choosing a workstream opens it in Engineering.

## Sub-features

- `palette-open` opens the palette from the keyboard or the search box.
- `palette-filter` narrows results as the user types.
- `palette-open-project` opens a project's tab and page.
- `palette-open-workstream` opens a workstream in Engineering.

## How to get to it (user POV)

- Press ⌘K on any screen (⌘K again closes it).
- Choose the magnifier at the top of the sidebar (in the classic layout, `Find anything…` in the top bar).
- Choose File → Search….

## Driving it with verify.mjs

Preconditions:

- Baseline instance (the seeded `Notes API` project exists).

- **Open, filter, choose.** Run `node $V drive <name> .claude/skills/verify/journeys/palette.jsonl`. `palette.results.png` shows the palette with `Notes API` typed and the project among the results.
- **Result.** `palette.opened.png` shows the `Notes API` project page (`‹ All projects`, `Active`, the counters) and `Notes API` as a project row in the sidebar.
- **Workstreams.** After the New task journey, copy `palette.jsonl` with the workstream's title as the text; Return opens it in Engineering.

## Gotchas

- Opening a project adds it to the sidebar, which persists in the instance's state, so later journeys start on that project.
- Escape closes the palette without choosing.
