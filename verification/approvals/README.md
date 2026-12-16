# Engineering approvals model (TLA+)

How a person's answer to an approval card is taken
(`apps/server/src/domain/approval_resolution.rs` `resolve`): an `execute`
approval that parks a run until someone says yes, a `tool` approval the agent's
hook polls, and auto-merge's wait on pending approvals
(`apps/server/src/plugins/review.rs`). The header of
[`Approvals.tla`](Approvals.tla) says what each process stands for. Run it as
the [lease model](../leases/README.md#run-it-by-hand) says:
`verification/approvals/check.sh`, whose checks are listed in
[`checks`](checks).

## The rules

| Rule | In plain words |
|---|---|
| `DecidedOnce` | An approval is answered once: one decision, one `approval.resolved`. |
| `DeniedRunNeverRuns` | A run only waits for, or runs on, an approval that says yes, and never after the user cancelled it. |
| `ToolRunsOnlyIfApproved` | The agent runs a tool only on an answer that stays `approved`. |
| `MergeWaitsOnlyOnAnswerable` | Auto-merge waits only on approvals someone can still answer. |

## The checks

| Check | What it is | Result |
|---|---|---|
| `fixed` | The code after this change | pass: 3,107 states |
| `as-is` | The code before it | breaks `MergeWaitsOnlyOnAnswerable` in 3 steps |
| `finding-denied-run-queued` | Guards read, then an unconditional write, then the events | breaks `DeniedRunNeverRuns` in 5 steps: approve reads `pending_approval`, the user cancels, the approval's `run.queued` puts the run back in the queue |
| `finding-execute-decided-twice` | The same, approve and deny at once | breaks `DecidedOnce` in 7 steps: both answers are recorded |
| `finding-tool-runs-then-denied` | A tool decision written unconditionally | breaks `ToolRunsOnlyIfApproved` in 6 steps: the hook reads `approved` and runs the tool, then a deny overwrites it |
| `finding-merge-waits-on-orphan` | Auto-merge counts every pending approval | breaks `MergeWaitsOnlyOnAnswerable` in 2 steps: a tool approval of a run that ended holds the merge for ever |

The fix: `claim_decision` writes a decision only while the row is still
`pending` (`where status = 'pending'`), so the first answer wins and the rest
are refused; an `execute` answer re-reads its run and claims inside one
transaction under the workstream lock, with its events; auto-merge counts only
approvals `resolve` would still take (`waiting_on_a_person`).

Regression tests, each failing on the code before the change:
`apps/server/tests/approval_races.rs`.

## Assumptions and what it leaves out

- Each SQL statement is one step; a transaction is one step.
- One execute approval and one tool approval, each with its own run.
- Investigation, discovery-access, commit-limit and handoff approvals use the
  same claim; they are not modelled.
- Liveness is not checked.
