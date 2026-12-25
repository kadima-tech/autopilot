# Delegation model (TLA+)

A TLC-checked model of work that somebody hands to an agent: a project
manager's `delegate` or investigation, a run's `ap delegate`, an MCP client's
`propose_work`. Each stretch of that work (an **episode**) ends in exactly one
report for whoever handed it over, whatever crashes, moves or is sent twice in
between. CI runs every check below on each pull request (`Formal models`,
[`../README.md`](../README.md)).

```sh
verification/delegation/check.sh                  # every check
verification/delegation/check.sh no_recovery      # one check
verification/delegation/check.sh --list           # the checks and what each must give
```

## Where it is in the code

Everything is in `apps/server/src/domain/`.

| Model action | Code |
|---|---|
| `Create` | `planning_actions.rs` claims an action and opens its delegation in one transaction; `tasks.rs` `create_task_from` opens it with the start for `ap delegate` and the MCP tool. The request key makes a repeat the same delegation (`delegations.rs` `open`) |
| `Start` | `tasks.rs` `create_task_from` binds the delegation to the new workstream; its `run.queued` takes it up (`delegations.rs` `follow`) |
| `End`, `Report` | `store.rs` `append_workstream_at` calls `follow` for every event, so the ending, the row in `agent_reports` and the line in the chat are one transaction |
| `EndAgain` | the key of `agent_reports` is the delegation and the episode, and only an open delegation is reported |
| `Move`, `StaleEnd` of a lease | `lease_fence.rs`; in detail in [`../leases`](../leases/README.md) and [`../switch`](../switch/README.md) |
| `HandOn` | `run_completion.rs`: another repository, an investigation that hands over to engineering, a steer (`delegations.rs` `hand_on`). For the first two the same transaction stores that the next start is owed (`owed_starts.rs` `owe`) |
| `"owed"` | `runs.start_owed`. The transaction that makes the next workstream settles it (`owed_starts.rs` `settle_with`). After a crash `delegations.rs` `recover` leaves such work alone, and the signal loop starts it (`run_completion.rs` `start_owed_runs`) |
| `CannotStart` | `run_completion.rs` `reopen`: the workstream open again, the report and what was owed, in one transaction, for a ticket with the card that asks to start it |
| `StaleEnd` of a run | `follow` reports only the run that carries the delegation now |
| `Resume` | a new `run.queued` on the workstream of an ended delegation opens the next episode |
| `Boot` | `main.rs` calls `planning_actions.rs` `recover_applying` and `delegations.rs` `recover` before it serves anything |

## The checks

Results with TLC `2026.12.16` (the pinned jar), on a laptop with 14 cores; all
of them together take 9 seconds:

| Check | What is broken | Result |
|---|---|---|
| `safety` | nothing: two delegations, four faults | pass: 12,420 states |
| `liveness` | nothing: two delegations, two faults | pass: 2,827 states |
| `liveness-faults` | nothing: one delegation, four faults | pass: 358 states |
| `reaches_both_episodes` | nothing: stalled, resumed, finished and reported twice must be reachable | breaks `NeverReportsBothEpisodes` in 7 steps |
| `nobody_told` | a run's end writes no report | breaks `EveryEndIsReported` in 5 steps |
| `report_after_end` | the report is a later step that only the server's memory knows of | breaks `EveryEndIsReported` in 5 steps |
| `report_after_end-crash` | the same, with a crash in between | breaks `EveryEpisodeIsReported` in 11 steps |
| `stalled_not_an_end` | a parked run is not reported | breaks `EveryEndIsReported` in 5 steps |
| `link_after_start` | the run starts first, who asked for it is stored later | breaks `EveryRunHasAReturnAddress` in 4 steps |
| `link_after_start-crash` | the same, with a crash in between | breaks `EveryDelegationComesBack` in 9 steps |
| `no_request_key` | a repeated request starts another run | breaks `OneRunAtATime` in 6 steps |
| `no_report_key` | an ending that is sent again is reported again | breaks `AtMostOneReport` in 6 steps |
| `no_fence` | the previous lease of a moved run may still end it | breaks `ReportMeansStopped` in 6 steps |
| `any_run_ends` | the ending of a run that handed its work on counts | breaks `ReportMeansStopped` in 6 steps |
| `owed_is_ended` | a restart reports work as stopped and then starts its next run | breaks `ReportMeansStopped` in 8 steps |
| `owed_not_settled` | the next run starts and is still owed, so a restart starts another | breaks `OneRunAtATime` in 9 steps |
| `handed_on_is_ended` | a run that hands its work on reports it as ended | breaks `ReportMeansStopped` in 5 steps |
| `no_recovery` | a restart forgets the work that waited for its next run | breaks `EveryDelegationComesBack` in 6 steps |

## The rules

| Rule | In plain words |
|---|---|
| `OneRunAtATime` | One request has one run at a time, however often it is sent. |
| `EveryRunHasAReturnAddress` | Work that runs for someone knows for whom, from its first moment. |
| `EveryEndIsReported` | From the moment the work stops, its delegator has the report. |
| `AtMostOneReport` | An episode is reported once. |
| `ReportMeansStopped` | A report never arrives while the work goes on elsewhere. |
| `EveryDelegationComesBack` | Whatever crashes, what was asked for comes back. |
| `EveryEpisodeIsReported` | So does every later stretch of it. |

## Assumptions and what is left out

- **A run ends at some point.** Leases that expire and recoveries that run out
  see to a lost worker ([`../leases`](../leases/README.md)). An agent that works
  on without getting anywhere is not ended by anything yet.
- **What the delegator does with a report.** It is stored and in the chat;
  nothing here wakes a project manager or records that one read it.
- **Work a ticket's discovery holds.** At a restart it is left to discovery,
  which settles a ticket with nothing running by itself
  (`plugins/discovery.rs` `settle_stopped`).
- **A second delegation of the same ticket** ends one that never started. The
  model has one request per delegation.
- **A refused planning action** has its row in `agent_reports`, but its chat
  hears of it from the action's own result and gets no second line.
- **The review of a change** that delegated work opened.
- **Bounds.** Two delegations with two episodes each, and four faults.
