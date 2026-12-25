# Delegation models (TLA+)

`DelegationReport.tla` is a TLC-checked model of work that somebody hands to an agent: a project
manager's `delegate` or investigation, a run's `ap delegate`, an MCP client's
`propose_work`. Each stretch of that work (an **episode**) ends in exactly one
report for whoever handed it over, whatever crashes, moves or is sent twice in
between, and a project manager (PM) who handed it over gets a turn for it.
`ReviewHandoff.tla` looks inside one such stretch whose change goes to a review
agent: from the end of the engineer's run to the report with the verdict. CI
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

Of `ReviewHandoff.tla`, in `review_handoffs.rs` unless it says otherwise:

| Model action | Code |
|---|---|
| `Finish` | `run_completion.rs` `complete_run` calls `begin` in the transaction of the run's ending |
| `Sweep`, `tasks` | `sweep`, every 3 seconds; `Moving` marks what a task of the process is on |
| `OpenChange` | `open`, then the review plugin's `enqueue` and `queue_review`, which stores the turn and the stage together and refuses while a run works |
| `CannotOpen` | `opened`, after `change.failed` |
| `Judge` | `node_turns.rs` `finish` stores the output, `tell_handler` gives it to the plugin |
| `Breaks`, `ReviewDeadline` | a failed or expired turn, and `node_turns.rs` `end_stuck` |
| `TryAgain`, `GiveUp` | `try_again` |
| `ApplyEnd`, `ApplyChanges` | `decide`, which only the turn on the row can call with effect (`LateVerdict`) |
| `highRisk` | `plugins/review_route.rs` `person_decides`: a high-risk change, or an approval without running the app |
| `SendBack` | `send_back`; `run_started` closes the row in the transaction that queues the run |
| `NotReturned` | `not_returned` |
| `PersonWrites`, `PersonSettles` | `run_started`; `settled_by_a_person` |
| `Boot` | `node_turns.rs` `recover` ends the review that was cut off; `delegations.rs` `recover` leaves work in review alone |

The models leave out who decided and when a person was done with a change:
`planning_actions.decided_by`, and `resolved_at` and its two columns on
`review_handoffs`. They are written with the claim, the dismissal, or the event
that ends the wait, and no step above reads them; the pending feed does.

## The checks

Results with TLC `2026.12.16` (the pinned jar), on a laptop with 14 cores; all
of them together take a minute:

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


`ReviewHandoff.tla`, with 3 rounds and 3 tries of each review:

| Check | What is broken | Result |
|---|---|---|
| `review-safety` | nothing: two episodes, five faults | pass: 162,884 states |
| `review-liveness` | nothing: two episodes, three faults | pass: 74,853 states |
| `review-reaches_approval_after_rework` | nothing: an approval in the second round must be reachable | breaks `NeverApprovedAfterRework` in 10 steps |
| `review-reaches_out_of_rounds` | nothing: three rounds without an approval must be reachable | breaks `NeverOutOfRounds` in 15 steps |
| `review-reaches_person_after_rework` | nothing: a high-risk change that is reviewed, reworked, approved by the agent and left to a person must be reachable | breaks `NeverLeftToAPersonAfterRework` in 10 steps |
| `review-reaches_out_of_rounds-high_risk` | nothing: so must one that runs out of rounds | breaks `NeverOutOfRoundsAtHighRisk` in 15 steps |
| `approval_is_enough` | the agent's approval of a high-risk change ends as approved | breaks `HighRiskIsNeverApproved` in 5 steps |
| `done_before_review` | the run's end is reported although the change goes to review | breaks `NoReportBeforeTheVerdict` in 2 steps |
| `handoff_in_memory` | only a task of the server knows that a review follows | breaks `EveryEpisodeIsReported` in 4 steps |
| `report_after_verdict` | the verdict ends the work, the report is a later step | breaks `TheVerdictIsReported` in 3 steps |
| `report_after_verdict-crash` | the same, with a crash in between | breaks `EveryEpisodeIsReported` in 8 steps |
| `changes_are_reported` | every request for changes is a report | breaks `NoReportBeforeTheVerdict` in 5 steps |
| `changes_are_reported-twice` | the same | breaks `OneReportPerDelegation` in 6 steps |
| `recovery_stalls_review` | a restart takes work in review for work that never got its run | breaks `WorkInReviewIsNotStalled` in 4 steps |
| `recovery_stalls_review-twice` | the same | breaks `OneReportPerDelegation` in 6 steps |
| `cleanup_stalls_review` | the check that settles a ticket with nothing running does so | breaks `WorkInReviewIsNotStalled` in 3 steps |
| `no_sweep` | a step whose task is gone is not taken up again | breaks `EveryEpisodeIsReported` in 4 steps |
| `sweep_beside` | the sweep also takes up a step that a task is on | breaks `CommentsReachTheEngineerOnce` in 8 steps |
| `review_queued_twice` | a review is queued without looking for one that has the change | breaks `OneReviewAtATime` in 4 steps |
| `review_beside_engineer` | a change that is opened late is reviewed while the engineer goes on | breaks `NobodyWorksDuringAReview` in 4 steps |
| `return_in_steps` | the engineer starts first, that the comments are sent is stored later | breaks `CommentsReachTheEngineerOnce` in 7 steps |
| `no_review_deadline` | a review that gets nowhere is never ended | breaks `EveryEpisodeIsReported` in 18 steps |
| `silent_breakdown` | the last try breaks off and nobody is told | breaks `TheVerdictIsReported` in 9 steps |
| `old_verdict_counts` | the verdict of a review that was replaced is applied | breaks `NoReportBeforeTheVerdict` in 5 steps |
| `rounds_in_memory` | a restart counts the rounds from one again | breaks `RoundsAreBounded` in 18 steps |
| `no_round_limit` | a review may always send the work back | breaks `RoundsAreBounded` in 16 steps |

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

And of a review:

| Rule | In plain words |
|---|---|
| `OneReportPerDelegation` | However many rounds, reviewers and restarts, there is one report. |
| `NoReportBeforeTheVerdict` | It does not come while an engineer or a reviewer has the work. |
| `TheVerdictIsReported` | From the moment the review is over, the delegator has it. |
| `WorkInReviewIsNotStalled` | Work in review is never reported as stalled. |
| `RoundsAreBounded` | At most 3 reviews, so the engineer is sent back at most twice. |
| `OneReviewAtATime` | A change has one reviewer. |
| `NobodyWorksDuringAReview` | The engineer and the reviewer take turns. |
| `CommentsReachTheEngineerOnce` | The comments of a round start the engineer once. |
| `ApprovalIsOfThisWork` | An approval that is reported is the newest review's. |
| `HighRiskIsNeverApproved` | The last word on a high-risk change is a person's. |
| `EveryEpisodeIsReported` | Whatever breaks off, the work comes back. |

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
- **How the two models meet.** For `DelegationReport.tla` a review is part of
  the work: it still has its run until the verdict, which is an ending like any
  other. `ReviewHandoff.tla` leaves out the PM's turns.
- **Who has the last word** is fixed for the work. The code finds it out in each
  round, from the whole change and from whether that review ran the app.
- **A review that waits in the queue** for a free computer has no deadline, as a
  queued run has none.
- **A step that fails for ten minutes** goes to a person. The model has no clock:
  there it is tried again until it works.
- **The comment on the pull request** is sent after the verdict is stored, once,
  and is lost when that fails. The engineer gets the comments either way.
- **A person who goes on after the report** starts a new episode, whose rounds
  count from one.
- **Bounds.** Two delegations with two episodes each, and three faults; one
  delegation with four.
