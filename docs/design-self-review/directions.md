# Directions — Design review flow v1 — Design entry view

_Annotated low-fi spec · pack: Design Shotgun · version 1_

## Directions

### 1. Same-surface review tab

Keep Design review flow v1 — Design entry view inside the project's existing detail surface as a tab, with a stage rail and one artifact panel. Ticket entry opens the same tab with the ticket preselected.

Tradeoffs:
- Fewest new concepts; reuses project navigation and permissions.
- The tab must stay legible while the project page already carries repositories, harnesses and integrations.

Best for: Teams that already live in the project page and want design in the same context.

### 2. Focused review workspace

Open Design review flow v1 — Design entry view as a focused, full-width review workspace reached from the project or a ticket, with a stage rail, pinned spec and version history in one column.

Tradeoffs:
- More room for long artifacts and gate decisions.
- Feels closer to a second app, so navigation back to project/ticket must be explicit.

Best for: Reviews where reading long specs and comparing versions is the main activity.

### 3. Ticket-first review entry

Start Design review flow v1 — Design entry view from a ticket and keep the ticket as the home, with the project Design surface acting as an index over ticket-attached reviews.

Tradeoffs:
- Matches where the design request usually originates.
- Project-level reviews without a ticket need a clear entry path of their own.

Best for: Planning boards where every design effort starts from a ticket.

## Comparison

| Direction | New concepts | Gate clarity | Version traceability | Best fit |
| --- | --- | --- | --- | --- |
| Same-surface review tab | low | medium | high | Teams that already live in the project page and want design in the same context. |
| Focused review workspace | medium | high | high | Reviews where reading long specs and comparing versions is the main activity. |
| Ticket-first review entry | low | medium | high | Planning boards where every design effort starts from a ticket. |

## Recommendation

Recommend **Same-surface review tab** for v1 because it keeps the review inside the existing project surface while still preserving the fixed stage record. Choose exactly one direction at G2; the choices are material, not visual variants.

## G2 checklist

- [ ] The directions differ in structure or workflow, not only styling.
- [ ] Each direction names a real tradeoff.
- [ ] The recommended direction is testable in v1.
- [ ] Choosing one direction will lock this version.

## Author notes

_No extra notes were supplied for this run._
