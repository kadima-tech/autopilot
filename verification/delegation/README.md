# Delegation model (TLA+)

A TLC-checked model of work that somebody hands to an agent: a project
manager's `delegate` or investigation, a run's `ap delegate`, an MCP client's
`propose_work`. Each stretch of that work (an **episode**) ends in exactly one
report for whoever handed it over, whatever crashes, moves or is sent twice in
between, and a project manager (PM) who handed it over gets a turn for it. CI
runs every check below on each pull request (`Formal models`,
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
| `End` of work that was handed on and did not start | `delegations.rs` `not_handed_on`; for a ticket's next step in one transaction with the approval that starts it later (`run_completion.rs` `hand_off`) |
| `EndAgain` | the key of `agent_reports` is the delegation and the episode, and only an open delegation is reported |
| `Move`, `StaleEnd` of a lease | `lease_fence.rs`; in detail in [`../leases`](../leases/README.md) and [`../switch`](../switch/README.md) |
| `HandOn` | `run_completion.rs`: another repository, an investigation that hands over to engineering, a steer (`delegations.rs` `hand_on`). For the first two the same transaction stores that the next start is owed (`owed_starts.rs` `owe`) |
| `"owed"` | `runs.start_owed`. The transaction that makes the next workstream settles it (`owed_starts.rs` `settle_with`). After a crash `delegations.rs` `recover` leaves such work alone, and the signal loop starts it (`run_completion.rs` `start_owed_runs`) |
| `CannotStart` | `run_completion.rs` `reopen`: the workstream open again, the report and what was owed, in one transaction, for a ticket with the card that asks to start it |
| `StaleEnd` of a run | `follow` reports only the run that carries the delegation now |
| `Resume` | a new `run.queued` on the workstream of an ended delegation opens the next episode. For a ticket's next step that a card started, a start that a crash cut short is repeated (`run_completion.rs` `start_owed_handoffs`) |
| `Deadline` | `lease_fence.rs` `park_stuck`, called by `worker_hub.rs` `run_upkeep` |
| `Pause`, `Continue` | `run_completion.rs` stores when the limit resets (`usage_limit.rs` `decide_run_pause`); `continue_paused_runs` starts the next run then, or reports that the pause waits for the user |
| `News`, `Wake` | `wakes.rs` `due` reads what is unhandled from the database every 2 seconds; the request key of a woken turn is new each time |
| `StartTurn` | `wakes.rs` `take`, when a turn of the PM is leased |
| `FinishTurn`, `TurnFails`, `Stop` | `wakes.rs` `settle`, in the transaction that ends the turn |
| `Boot` | `main.rs` calls `planning_actions.rs` `recover_applying` and `delegations.rs` `recover` before it serves anything, and `worker_hub.rs` `recover_turns` ends the turns that were cut off |

## The checks

Results with TLC `2026.12.16` (the pinned jar), on a laptop with 14 cores; all
of them together take 40 seconds:

| Check | What is broken | Result |
|---|---|---|
| `safety` | nothing: two delegations, three faults | pass: 289,813 states |
| `liveness` | nothing: two delegations, two faults | pass: 88,840 states |
| `liveness-faults` | nothing: one delegation, four faults | pass: 3,858 states |
| `reaches_both_episodes` | nothing: stalled, resumed, finished and reported twice must be reachable | breaks `NeverReportsBothEpisodes` in 7 steps |
| `reaches_both_handled` | nothing: a PM that handled both of those reports must be reachable | breaks `NeverHandlesBothEpisodes` in 13 steps |
| `nobody_told` | a run's end writes no report | breaks `EveryEndIsReported` in 5 steps |
| `report_after_end` | the report is a later step that only the server's memory knows of | breaks `EveryEndIsReported` in 5 steps |
| `report_after_end-crash` | the same, with a crash in between | breaks `EveryEpisodeIsReported` in 14 steps |
| `stalled_not_an_end` | a parked run is not reported | breaks `EveryEndIsReported` in 5 steps |
| `link_after_start` | the run starts first, who asked for it is stored later | breaks `EveryRunHasAReturnAddress` in 4 steps |
| `link_after_start-crash` | the same, with a crash in between | breaks `EveryDelegationComesBack` in 7 steps |
| `no_request_key` | a repeated request starts another run | breaks `OneRunAtATime` in 6 steps |
| `no_report_key` | an ending that is sent again is reported again | breaks `AtMostOneReport` in 6 steps |
| `no_fence` | the previous lease of a moved run may still end it | breaks `ReportMeansStopped` in 6 steps |
| `any_run_ends` | the ending of a run that handed its work on counts | breaks `ReportMeansStopped` in 6 steps |
| `owed_is_ended` | a restart reports work as stopped and then starts its next run | breaks `ReportMeansStopped` in 8 steps |
| `owed_not_settled` | the next run starts and is still owed, so a restart starts another | breaks `OneRunAtATime` in 9 steps |
| `handed_on_is_ended` | a run that hands its work on reports it as ended | breaks `ReportMeansStopped` in 5 steps |
| `no_recovery` | a restart forgets the work that waited for its next run | breaks `EveryDelegationComesBack` in 6 steps |
| `no_deadline` | a run that gets nowhere is never ended | breaks `EveryDelegationComesBack` in 5 steps |
| `paused_forever` | nothing continues a paused run | breaks `EveryDelegationComesBack` in 6 steps |
| `pause_is_ended` | a run that will continue by itself reports that it stopped | breaks `ReportMeansStopped` in 5 steps |
| `no_wake` | a report lands in the chat but starts no turn | breaks `EveryEndIsHandled` in 6 steps |
| `wake_in_memory` | the wake is a signal, which a crash loses | breaks `EveryEndIsHandled` in 8 steps |
| `handled_at_start` | a report is ticked off when a turn starts with it | breaks `HandledMeansATurnHadIt` in 7 steps |
| `stop_ticks_off` | a report is ticked off when the user stops its turn | breaks `HandledMeansATurnHadIt` in 7 steps |
| `reused_wake_key` | the next episode wakes with the request key of the last one | breaks `EveryEndIsHandled` in 11 steps |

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
| `HandledMeansATurnHadIt` | A report is ticked off by a turn that completed with it, not by one that only started. |
| `HandledOnce` | No report is handled twice. |
| `EveryEndIsHandled` | Every report gets such a turn, whatever crashes or fails, unless the work goes on or the user stopped the turn. |

## Assumptions and what is left out

- **A run that gets nowhere is ended by its deadline**, and nothing else
  promises that a run ends. Progress is something the run had not done before,
  so a loop whose steps all differ is only ended by the worker's own limit of
  eight hours. A run that waits for a person or for a computer has no deadline.
- **What the PM does with a report.** Its turn completes with it; whether it
  acted well is not a question for a model. A run or an MCP client that
  delegated reads its reports itself and is not woken.
- **Turns that keep failing** are tried again later each time, up to an hour
  apart, and the user is told after three. The model has no clock: it only says
  that they are tried again.
- **Answers to questions** (`agent_threads.rs`) wake the chat that asked in the
  same way, from the same query. Only reports are modelled.
- **A turn the user starts** is modelled only while a stopped turn left reports.
- **Work a ticket's discovery holds.** At a restart it is left to discovery,
  which settles a ticket with nothing running by itself
  (`plugins/discovery.rs` `settle_stopped`).
- **A second delegation of the same ticket** ends one that never started. The
  model has one request per delegation.
- **A refused planning action** has its row in `agent_reports`, but its chat
  hears of it from the action's own result and gets no second line.
- **The review of a change** that delegated work opened.
- **Bounds.** Two delegations with two episodes each, and three faults; one
  delegation with four.
