# Product-to-engineering ticket start model (TLA+)

A planned ticket in a project whose workflow has a Discovery node becoming an
engineering worker: a person's start (`board_start.rs` `start_ticket`), the
discovery turn it queues (`plugins/discovery.rs`), the discovery verdict
starting engineering (`workflow_dispatch.rs`), and the user cancelling the
ticket. The header of [`TicketStart.tla`](TicketStart.tla) maps each process to
its code. Run it as the [lease model](../leases/README.md#run-it-by-hand) says:
`verification/ticket-start/check.sh`, whose checks are listed in
[`checks`](checks).

## The rules

| Rule | In plain words |
|---|---|
| `CancelledTicketGetsNoWorker` | A ticket the user cancelled never gets a worker afterwards. |
| `OneWorker` | One worker per ticket. |
| `OneDiscoveryAtATime` | A second start does not queue a second discovery turn. |
| `DiscoveryAgreesWithWork` | The ticket's discovery record never says engineering could not start while it is running. |

## The checks

| Check | What it is | Result |
|---|---|---|
| `fixed` | The code after this change | pass: 494 states |
| `as-is` | The code before it | breaks `OneDiscoveryAtATime` in 9 steps |
| `finding-start-overwrites-cancel` | `start_ticket` reads the status, then writes `in_progress` | breaks `CancelledTicketGetsNoWorker` in 11 steps |
| `finding-cancel-before-insert` | `create_task` checks `cancelled` before its transaction | breaks `CancelledTicketGetsNoWorker` in 11 steps |
| `finding-second-discovery-turn` | Every start queues a discovery turn | breaks `OneDiscoveryAtATime` in 7 steps |
| `finding-needs-human-while-running` | A refused late verdict writes `needs_human` | breaks `DiscoveryAgreesWithWork` in 16 steps |

The fix: `start_ticket` moves the status in one transaction with the row
locked; `create_task` re-checks `cancelled` inside its transaction with the
row locked; the Discovery node queues no turn while one is active for the
ticket; a verdict whose start is refused leaves the record alone while the
ticket has work.

Regression tests, each failing on the code before the change:
`apps/server/tests/workflow_lifecycle.rs`
(`starting_a_ticket_again_while_discovery_judges_it_queues_no_second_turn`,
`a_start_racing_a_cancel_starts_no_worker`).

## Assumptions and what it leaves out

- `BOARD_STARTS` is one lock per server process; one server process runs
  (`DataDirLock`).
- Each SQL statement is one step; a transaction is one step.
- One ticket, two starts, two discovery verdicts, one cancel.
- Discovery verdicts other than "ready" are not modelled.
