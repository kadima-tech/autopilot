# Run lifecycle model (TLA+)

What one Autopilot run must do in the **target design**: approval, a fenced
lease on a device, the harness's turn, a platform-owned push and pull request,
on-demand VMs bound to the lease, and recovery from disconnects and crashes.
It states expected behaviour for the redesign; where today's code does the
same thing ([`../leases/`](../leases/README.md) models that code step by
step), it uses the code's names: the statuses of `RunStatus` in
`crates/contracts/src/domain.rs` and the epoch fence of
`lease_fence::fence_lease`.

Run it as [`../README.md`](../README.md) says:

```sh
verification/runs/check.sh              # every check
verification/runs/check.sh expected     # one check
```

## The checks

`expected` checks every rule; each broken variant (`Mutation`) puts back one
known-bad design and must break the rule named. Bounds: workers `{w1, w2}`,
VMs `{v1}`, `MaxRecoveries = 1`, `MaxFaults = 3` (disconnects, crashes and
pauses together).

| Check | The broken design | Breaks |
|---|---|---|
| `expected` | none | nothing: every invariant and liveness property holds |
| `no_fence` | the server applies a worker's report without comparing the epoch | `StaleWritesRejected` |
| `complete_without_push` | a worker reports success before its branch is pushed | `CompletedWorkIsPushed` |
| `platform_fails` | running out of recoveries fails the run instead of stalling it | `OnlyUserOrHarnessEndsARun` |
| `no_pr_idempotency` | a retried "open PR" creates a second pull request | `AtMostOnePR` |
| `vm_unfenced` | a VM can be started by a worker whose lease is no longer live | `VMsNeedALiveLease` |
| `adopt_any` | a reconnecting worker keeps its lease, whichever process it is | `ReconnectKeepsOnlyOwnLease` |
| `no_vm_reaper` | VMs are never stopped when their lease ends | `NoOrphanVMs` (liveness) |

With the pinned TLC (`2026.12.16`), `expected` passes over 642,598 distinct
states in about a minute on 14 cores, and each broken variant breaks its rule
in 5 to 14 steps.

## The rules

| Rule | Kind | In plain words |
|---|---|---|
| `LeaseMatchesStatus` | safety | A run has a live lease exactly while it is leased or running. |
| `ReconnectKeepsOnlyOwnLease` | safety | A restarted worker never keeps its previous process's lease ([`../LeaseHolder.tla`](../LeaseHolder.tla)). |
| `LiveLeaseIsHeld` | safety | A live lease on a connected worker is one that worker process is executing. |
| `StaleWritesRejected` | safety | A write under a lease that is not the current one is never applied. |
| `CompletedWorkIsPushed` | safety | A completed run's work is on its branch. |
| `OnlyUserOrHarnessEndsARun` | safety | Only the user cancels a run; only its harness completes or fails it. |
| `AtMostOnePR` | safety | A run gets at most one pull request, and only once completed. |
| `VMsNeedALiveLease` | safety | A VM is only started under a live lease. |
| `TerminalIsFinal` | action | A completed, failed or cancelled run stays so. |
| `QueuedIsLeased` | liveness | A queued run on a fleet that recovers from its faults is picked up. |
| `CompletedGetsPR` | liveness | Every completed run ends up with its pull request. |
| `NoOrphanVMs` | liveness | No VM outlives its lease. |
| `WorkersLetGo` | liveness | A finished run leaves no worker executing it. |

Fairness: the platform's own steps and fault recovery get weak fairness; the
user (approve, cancel, retry) and the harness (push, finish) get none, so no
property relies on either acting.

## Assumptions and what it leaves out

- **Atomic steps.** Grant, report (fence and end of lease in one
  transaction) and an interruption are single steps here. Today's code does
  an interruption as several commits; [`../leases/`](../leases/README.md)
  models that and found a bug in it (`finding-double-interrupt`).
- **One run.** Not the one-active-run-per-workstream rule.
- **Left out:** control-plane restarts and the in-memory completion task
  (the lease model has them), the agent pushing to the forge itself, and the
  forge as a process of its own.
- **The agent's own push and pull request.** Since #1041 an agent may push
  and open its pull request itself. The platform adopts a pull request already
  open on the run's branch instead of opening a second one (#1048), so
  `AtMostOnePR` still describes the code; the model keeps only the platform's
  push and pull request.

## Pin

The pin in `verification/models.json` is `e805779e`. A lapsed lease ends in the transaction that interrupts its run
(`lease_fence.rs` `expire`), and a run whose completion was taken but not stored is
finished without a restart, or ends as failed after eight attempts
(`run_completion.rs` `give_up`). Both are steps this design already has: an
interruption, and an ending of a run whose lease is over.

At `8e8b6c42`, `lease_fence.rs` has a function that locks the
workstreams with a run on a device. It writes nothing, so no step changed.

At `4d88df43`, since the pin before it, a run that completes while the user
still has to answer its question goes to no review and opens no change. Its
ending is still the one transaction it was, and the answer starts another run
([`../delegation`](../delegation/README.md)), so the model is unchanged.

At `2b72ac05`, since `857dba11`, the
transaction that records a run's ending also records that its change goes to
review (`run_completion.rs`). A requested change starts a new run, so no step
here changed; [`../delegation`](../delegation/README.md) has the reviews.

At `857dba11`, the ending of a run whose work goes
on in another run now also stores that it owes that start, which is repeated when
it was cut short. The next run is a run of its own, so no step changed.

At `de099777`, a grant on a made device that is
draining or gone now gives no lease. The run stays `queued`, as after any
grant that did not happen, so no step changed.

At `1b15ee26`, the answer to an approval and the
end of its card are now one transaction, and a hand-off's next step starts after
it, again if it was cut short. That happens after the run has completed, and the
next step is a run of its own, so no step changed.

At `20509074`, when a ticket's next step could
not start, the approval for it, its card and the delegator's report are now
written together, after the run has completed. This model has no such approval,
so no step changed.

At `1dfd5444`, since `cd9b3c51`, a run
without progress for an hour is parked and its lease ended in one transaction
(`lease_fence.rs` `park_stuck`): `stalled`, from which only `UserRetry` goes
on, though here with recoveries left. The server itself now takes the
`UserRetry` step for a run paused on a usage limit when the limit resets
(`usage_limit.rs` `continue_paused_runs`).

At `cd9b3c51`, since `9aea48f7`, the database refuses a
second active lease of a run, and an interruption writes nothing for a run
that finished or was leased again. This model's grant and interruption are
single steps that already do so (`LeaseMatchesStatus`, `TerminalIsFinal`), so
no step changed.

At `9aea48f7`, since `eb1f65d3`, a move also takes the phones the run holds along, in the same
transaction, and is dropped when one it needs is not there. This model leaves
moves out, so no step here changed; [`../attached`](../attached/README.md) has
the phones.

At `eb1f65d3`, since `a3b789dc`, a running run can move to another computer: its lease ends and
the next epoch's opens in one transaction (`lease_fence.rs` `move_lease`). This
model leaves moves out; [`../switch`](../switch/README.md) has them, with the
same rules for the lease's holder and its writes. No step here changed.

At `a3b789dc`, since `90b9e2e2`, a completed run also stores which folders it changed, and the
grant reads the base branch's refs from a shared list; no state or step of the
model changed.

At `90b9e2e2`, since `699cf43a`, only `workstream_grant.rs` changed: a run is checked against
the one computer that would get it, and one that needs OpenShell waits for a
computer that has it instead of failing or landing on one without. A run that
waits is still `queued`, and a grant is still one insert that opens a lease
only while the run has no active one, so the model is unchanged.

At `699cf43a`, since `c20f046c`, #1044 made a grant open a lease only while the run has no active
one and made an interruption end exactly one lease, which matches this
model's atomic grant and interruption more closely than before; #1041 and
#1050 changed which tool endpoints a lease names and let release and canvas
runs push. `expected` and every broken variant were run uncached on the
merged model tree and gave what they must.
