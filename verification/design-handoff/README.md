# Design-to-engineering handoff model (TLA+)

A design review approved and its pinned spec handed to the implementation
ticket: G3 (`design_stage.rs` `decide_design_gate`), the canvas
(`approve_design_proposal`) and the Handoff stage all end in
`pin_approved_spec`; a design stage queues a design turn (`enqueue`) whose end
writes a version or blocks the review (`design_agent.rs` `fail`). The header of
[`DesignHandoff.tla`](DesignHandoff.tla) says what each process stands for.
Run it as the [lease model](../leases/README.md#run-it-by-hand) says:
`verification/design-handoff/check.sh`, whose checks are listed in
[`checks`](checks).

## The rules

| Rule | In plain words |
|---|---|
| `HandedOffOnce` | Engineering is started from one design approval. |
| `HandoffIsFinal` | A handed-off review stays handed off. |
| `HandedOffTicketIsDone` | A handed-off review's design ticket stays done. |
| `NoTurnAfterHandoff` | No design turn works on a review after its handoff. |
| `CancelledTicketStaysCancelled` | A design ticket the user cancelled is not handed off. |

## The checks

| Check | What it is | Result |
|---|---|---|
| `fixed` | The code after this change | pass: 80 states |
| `as-is` | The code before it | breaks `CancelledTicketStaysCancelled` in 4 steps |
| `finding-stage-reopens-handoff` | Checks read, then the stage queues its turn and sets the review in progress | breaks `HandoffIsFinal` in 6 steps |
| `finding-ticket-reopened-after-handoff` | The same | breaks `HandedOffTicketIsDone` in 6 steps |
| `finding-turn-after-handoff` | The same | breaks `NoTurnAfterHandoff` in 5 steps |
| `finding-cancelled-ticket-handed-off` | A handoff marks the design ticket done whatever its status | breaks `CancelledTicketStaysCancelled` in 4 steps |

`HandedOffOnce` holds before and after: a second handoff collides with the
first on `design_versions`' unique `(review_id, stage, version)`. The fix makes
it a refusal rather than a database error.

The fix: queuing a design turn and pinning a spec both lock the review row and
re-check that it is not handed off and no design turn is working, and the
stage's status writes happen in that transaction; a handoff refuses a
cancelled design ticket; a design status update never moves a cancelled
design ticket.

Regression test, failing on the code before the change:
`apps/server/tests/canvas.rs`
(`approving_a_cancelled_design_ticket_leaves_it_cancelled`). The stage racing
a handoff is checked by the model only: no test harness queues a design turn
through the API.

## Assumptions and what it leaves out

- Each SQL statement is one step; a transaction is one step.
- One review, two approvals, one stage run, one cancel.
- G1 and G2 decisions, direction selection and grounding are not modelled.
