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
