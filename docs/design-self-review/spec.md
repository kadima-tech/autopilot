# Design spec — Design review flow v1 — Design entry view

_Annotated low-fi spec · pack: Design Shotgun · version 1_

**Chosen direction (G2):** Same-surface review tab

Keep Design review flow v1 — Design entry view inside the project's existing detail surface as a tab, with a stage rail and one artifact panel. Ticket entry opens the same tab with the ticket preselected.

## Scope

Build the Design review flow v1 — Design entry view surface as one project-level Design entry plus a ticket action. The surface owns the review record, stage artifacts, gate decisions, version history and the pinned spec. It does not own implementation.

## Layout and flow

1. **Project Design tab.** Lists reviews for the project with status, mode, pack, current stage and pending gate. Primary action: new review.
2. **Review header.** Shows project/ticket links, mode, pack, current gate and pinned spec id. No worker-start control.
3. **Stage rail.** Brief, Critique, Directions, Spec, Handoff. A stage is locked until its predecessor and gate are satisfied.
4. **Artifact panel.** Renders the selected version in its fixed format. Markdown is rendered as text; HTML runs in a sandboxed frame; image artifacts are only possible when a harness qualifies.
5. **Gate bar.** Approve or reject the pending gate with a note. G2 shows the directions and requires one choice. G3 pins the exact spec version.
6. **Ticket entry.** Starting from a ticket creates or opens a review attached to that ticket and the project.

## Wireframe (low-fi)

```text
+--------------------------------------------------------------+
| Project > Design                          [ New review ]     |
+---------------------+----------------------------------------+
| Reviews             | Review: <title>             G2 pending |
| - <title> G2        | Brief ✓  Critique ✓  Directions ● ...  |
| - <title> done      |----------------------------------------|
|                     | Artifact: directions v2                |
|                     | [variant cards + comparison table]     |
|                     |----------------------------------------|
|                     | Gate: choose one direction  [Approve]  |
+---------------------+----------------------------------------+
```

## Annotations

- **A1 · Project header** — Design tab for proj_autopilot; review list is the index, not a second app.
- **A2 · Stage rail** — Brief → Critique → Directions → Spec → Handoff, with G1/G2/G3 gate markers and version counts.
- **A3 · Artifact panel** — Renders the Annotated low-fi spec for the selected stage/version.
- **A4 · Gate bar** — Only the pending gate is actionable. Approved versions are labelled and immutable.
- **A5 · Ticket entry** — Start design review from any ticket; the review resolves to the same project Design record.
- **A6 · Handoff** — Creates exactly one planning ticket and never starts a worker.
- **A7 · Direction** — Same-surface review tab — Keep Design review flow v1 — Design entry view inside the project's existing detail surface as a tab, with a stage rail and one artifact panel. Ticket entry opens the same tab with the ticket preselected.

## States

- **Empty:** no reviews yet; show modes and packs with availability so the first action is informed.
- **Loading:** skeleton/row placeholder; never render gate controls before versions load.
- **Blocked:** no qualified harness; show the reason and keep the review at the same stage without a version.
- **Gate rejected:** stage remains open; history records the rejection and note.
- **Handed off:** show the one implementation ticket and the pinned spec id; disable further stage runs.
- **Long content:** artifact panel scrolls independently; stage rail and gate bar stay visible.
- **Keyboard-only:** stage tabs, direction choice and gate actions are real buttons with visible focus.

## Accessibility

- Use a tablist for stages and `aria-selected` for the active version.
- Gate status is text, not colour alone; version status reads approved/draft.
- The HTML prototype frame is sandboxed and has an accessible title.

## Data and API

- `design_reviews` stores project/ticket attachment, mode, pack, current stage and pinned ids.
- `design_versions` is append-only; artifact content is never updated.
- `design_gate_decisions` records approved/rejected decisions and the chosen direction.
- Read endpoints expose capabilities, review summaries and one full review.

## Acceptance criteria

- The project Design tab lists versioned reviews attached to the project.
- Any planning ticket has a Start design review action that resolves to the same review record.
- Stage order and the three gates are enforced by the API, not only the UI.
- Re-running a stage creates a new version; an approved version is immutable.
- G3 pins one spec version; Handoff uses that exact version and creates exactly one planning ticket.
- Unsupported output modes and packs are visibly unavailable with a reason.
- No worker is started by the design flow.

## Out of scope

- Multi-reviewer approvals, comments and share links.
- Auto-implementation, worker start, Figma import/export.
- Arbitrary third-party skill installation.

## Pin

This spec is a draft until G3 approves it. G3 sets `pinned_spec_version_id`; handoff and the implementation ticket must use that exact version, not a later draft.
