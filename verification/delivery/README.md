# Engineering-to-product delivery model (TLA+)

From the end of an engineering run to its ticket being Done: run completion
opening or updating the pull request, the user's open-change command, the
review moving the ticket to In Review, the review's auto-merge and the
change-sync poller recording the merge, and a server restart at any point. The
header of [`Delivery.tla`](Delivery.tla) maps each process to its code. Run it
as the [lease model](../leases/README.md#run-it-by-hand) says:
`verification/delivery/check.sh`, whose checks are listed in [`checks`](checks).

## The rules

| Rule | In plain words |
|---|---|
| `MergeRecordedOnce` | A merge is recorded once: one `workstream.integrated`, one `pr.merged`. |
| `DoneTicketStaysDone` | A Done ticket is never moved back by the platform. |
| `OnePullRequest` | One pull request per workstream. |
| `NoChangeEventAfterMerge` | No `pr.opened`/`pr.updated` for a workstream whose merge is recorded. |
| `MergedTicketIsDone` | Once nothing is left to run, a merged pull request has its ticket Done. |

## The checks

| Check | What it is | Result |
|---|---|---|
| `fixed` | The code after this change | pass: 1,650 states |
| `as-is` | The code before it | breaks `OnePullRequest` in 5 steps |
| `finding-ticket-done-then-in-review` | The ticket's status read, then written unconditionally | breaks `DoneTicketStaysDone` in 9 steps: the review reads In Progress, the merge sets Done, the review writes In Review |
| `finding-merge-recorded-twice` | Auto-merge and the poller both record | breaks `MergeRecordedOnce` in 12 steps |
| `finding-restart-leaves-ticket-in-review` | The workstream recorded `done` before the ticket moves | breaks `MergedTicketIsDone` in 7 steps: a restart in between leaves the ticket In Review, and the poller skips a `done` workstream |
| `finding-two-pull-requests` | Run completion and the user both open one | breaks `OnePullRequest` in 5 steps |
| `finding-pr-updated-after-merge` | Run completion publishes from the row it read | breaks `NoChangeEventAfterMerge` in 9 steps |

The fix: the ticket moves with one conditional `update`; the merge is claimed
under the workstream lock and only the first recorder appends
`workstream.integrated` and publishes `pr.merged`; the ticket goes Done before
the workstream is recorded `done`; opening a pull request is serialised per
workstream and re-reads `pr_url`; nothing is published for a `done` workstream.

Regression tests, each failing on the code before the change:
`apps/server/tests/delivery_races.rs` (`MergeRecordedOnce`,
`DoneTicketStaysDone`). The other three findings are checked by the model
only.

## Assumptions and what it leaves out

- Each SQL statement and each forge call is one step.
- One ticket, one workstream, one run; one server restart.
- The forge is reliable: a call answers or the server restarts.
- Closing a pull request without merging is not modelled.
