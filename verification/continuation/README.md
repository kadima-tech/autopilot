# Workstream follow-up model (TLA+)

A person's message to a workstream becoming its next run
(`workstream_messages.rs` `message_workstream`, `tasks.rs`
`start_continuation`), and a finished run starting one follow-up with the
messages that waited behind it (`run_completion.rs`). The header of
[`Continuation.tla`](Continuation.tla) says what each process stands for. Run
it as the [lease model](../leases/README.md#run-it-by-hand) says:
`verification/continuation/check.sh`, whose checks are listed in
[`checks`](checks).

## The rules

| Rule | In plain words |
|---|---|
| `OneWorkingRun` | A workstream has one working run at a time. |
| `AppliedOnce` | A message is given to the agent once. |
| `NoLostMessage` | Every message starts a run or waits behind the working run, which takes it when it ends. |

## The checks

| Check | What it is | Result |
|---|---|---|
| `fixed` | The code after this change | pass: 68 states |
| `as-is` | The code before it | breaks `OneWorkingRun` in 8 steps |
| `finding-two-follow-up-runs` | A message and a finished run each start a run of their own | breaks `OneWorkingRun` in 8 steps |
| `finding-message-applied-twice` | The same | breaks `AppliedOnce` in 8 steps |
| `finding-message-lost-mid-start` | One start function, but no per-workstream lock | breaks `NoLostMessage` in 8 steps: a message recorded between a start reading the queue and inserting its run is left behind a run that began after it |

The fix: a message and a finished run start follow-ups through one function,
`start_queued_messages`, which starts nothing while a run is working and
otherwise starts one run with every message recorded since the latest run
began; a per-workstream advisory lock covers a message from reading the
latest run to its start, and a finished run's start. `start_continuation`
also refuses, under the workstream lock, while a run is working.

The first fix tried only that last check; the model, with the read and the
insert as separate steps, showed it loses a message
(`finding-message-lost-mid-start`).

Regression test, failing on the code before the change:
`apps/server/tests/continuation_races.rs`. A message lost or doubled as a run
ends is checked by the model only: the test would need a worker to finish a
run.

## Assumptions and what it leaves out

- Each SQL statement is one step; a transaction is one step.
- Two messages and the end of one run; the follow-up runs do not end.
- Steering (`interrupt`) and the chat engine's pending messages are not
  modelled; they deliver through `message_workstream`.
