# Design work as feature-linked tickets

Design is optional, feature-scoped work on the same planning board. It is not a
project-level review and it is not a new board, column or status.

## The loop

1. A **feature ticket** has a default-off `Needs design` flag.
2. Turning it on creates **exactly one linked design ticket** (`kind = design`)
   and one `design_reviews` record owned by that ticket. The design ticket
   records the feature it serves, the intent (`new_feature` or `iteration`) and
   the chosen output mode. Turning the flag on again reuses the same ticket.
3. Turning the flag off before any stage work deletes the design ticket and its
   review in one transaction, leaving no orphan. Once a stage or gate exists the
   flag cannot silently delete history; cancel the design ticket instead.
4. The design ticket lives in the normal statuses and columns. It can be
   dragged, filtered, reordered and synced like any other ticket, and its kind
   is visible on the card and the detail page.
5. `Start design` is the explicit human start action. It runs one next stage
   through the shipped five-stage engine: **Brief → Critique → Directions →
   Spec → Handoff**. It pauses at **G1**, **G2** and **G3**, showing the current
   stage and pending gate on the ticket. It never creates a workstream or a run.
6. G3 approves and pins the exact Spec version, compiles the Handoff artifact,
   attaches the pinned spec to the linked implementation ticket, and
   moves the design ticket to `done`. An existing implementation ticket is
   reused; no duplicate is created.

A feature without design simply goes straight to engineering.

## Intents

- **New feature** — the brief is built from the idea and the existing product
  patterns. Critique calls out missing states, edge cases and pattern conflicts.
- **Iteration** — the brief is pre-filled from the current route, components,
  screens and evidence. Critique is evidence-based and checks the built UI, and
  the spec separates **changes** from **stays**.

Both intents use the same five fixed artifacts and the same three gates.

## What was reused

- The v1 engine in `apps/api/src/domain/design-review.ts` and
  `design-artifacts.ts`: five fixed artifact shapes, three gates, immutable
  approved versions, pinned spec, harness capability probing, and the skill-pack
  registry.
- The existing `project_tasks` status set and kanban columns.
- The existing `design_reviews`, `design_versions` and `design_gate_decisions`
  tables; the design ticket is the review owner now.
- The project **Design** tab, now a filtered index over the ticket data plus the
  future design-system home.

## Data model (additive)

`project_tasks` gains `kind`, `needs_design`, `design_for_task_id`,
`design_intent`, `design_mode`, `design_pack_id`, `design_spec_version_id` and
`design_spec_review_id`. `design_reviews` gains `design_for_task_id`, `intent`
and `context`. A partial unique index enforces one design ticket per feature.

## Migration and legacy disposition

- v1 **project-level review records** are backfilled at boot
  (`migrateLegacyDesignReviews`): each review becomes the feature's design
  ticket, or gets one implementation ticket and one design ticket when it had no
  ticket. The migration is idempotent and also runs lazily on the design read
  paths.
- The old read routes (`GET /api/design/reviews`,
  `GET /api/design/reviews/:id`) stay as compatibility reads. They now resolve
  through design tickets and accept the feature ticket id via `projectTaskId`.
- `design.review.start` without a feature ticket is rejected with the
  feature-scoped path; `design.review.start` with a feature resolves to that
  feature's one design ticket.
- The v1 documentation and self-review output moved to
  [`docs/archive/`](./archive/), with the v1 decisions preserved as history.

## Follow-ups

1. Execute stage prompts through the selected harness adapter; the v1
   deterministic compiler is still the artifact generator.
2. Design-system implementation (tokens, components, Figma import/export) in
   the design-system home.
3. A first-class "changes vs stays" review UI for iteration specs (the artifact
   records it; the panel currently renders the Markdown).
4. Review lifecycle: cancel/supersede a started design ticket without deleting
   its gate history.
5. Optional tracker sync for design tickets (the same external fields are
   available, but only feature tickets are claimed today).
