# Environment switch model (TLA+)

A TLC-checked model of one run moving to another computer while it works
(`ap env switch`): the target is made ready first, the source hands over all
of its work, and one transaction moves the lease. CI runs every check below on
each pull request (`Formal models`, [`../README.md`](../README.md)).

```sh
verification/switch/check.sh                     # every check
verification/switch/check.sh commit_two_steps    # one check
verification/switch/check.sh --list              # the checks and what each must give
```

## What the code has

| Model action | Code |
|---|---|
| `RequestSwitch` | `apps/server/src/domain/env_switch.rs` `request`: the lease is looked up by the run's token; one open switch per run (a partial unique index) |
| `PickTarget` (an existing computer) | `env_switch.rs` `choose`, over `dispatch.rs` `elsewhere`; the slot it keeps is counted by `expected_on` |
| `TargetReady` | `env_switch.rs` `advance`: the target checked the branch out, and the switch records that worker process (`to_incarnation`) |
| `Seal` | `apps/worker/src/lease.rs` `run_until_left`, `apps/worker/src/handoff.rs` `pack` and `leave`; the report is the `PUT` with the package |
| `Commit` | `env_switch.rs` `hand_over` and `commit`, `workstream_grant.rs` `move_run`, `lease_fence.rs` `move_lease` (the transaction) |
| `Deliver` | the lease message to the target, after the transaction |
| `Land` | `handoff.rs` `land` and `restore`; the server records it in `env_switch.rs` `landed` |
| `MustLand` | `env_switch.rs` `pending`: every later lease of the workstream carries the package until a computer that restored it finishes a run |
| `Rollback` | `env_switch.rs` `roll_back`: a deadline, a target that failed or restarted, a source that declines, or a run that ended |
| `Resume` | `handoff.rs` `leave` asks until it is told `moved: false`; `lease.rs` starts the harness again on the same session |
| `ServerCrash` | the switch, its deadline and the package's keys are in `env_switches`, the package in the data directory; `env_switch.rs` `run` picks open switches up |
| `Place`, `Connect`, `Expire`, `Interrupt`, `Finish`, `StopStale` | the lease table, in more detail in [`../leases`](../leases/README.md) |
| `Provision`, and `PickTarget` of a device that must be made | `env_switch.rs` `make`, `made_devices.rs` `create`: the device and the switch's claim on it are one transaction |
| `HostCreates`, `HostFailsToCreate` | `made_devices.rs` `connected`, and `reported` with a device that `failed` |
| `NoteGone` | `made_devices.rs` `gone` and `drain_failed`: `lease_fence.rs` `end_with_device` ends the lease in the same transaction |
| `Drain`, `Destroy` | `made_devices.rs` `settle` drains what nothing claims, `rescue` saves its work, and only then `send_orders` leaves it out of what the host keeps |

The `-ephemeral` checks and the variants with a made device hold three rules
that the code keeps: a device reported gone ends its lease in the same step
(`gone_keeps_lease`), an aborted create is waited for and then destroyed
(`forget_on_abort`), and nothing is destroyed while it holds work that exists
nowhere else (`destroy_without_rescue`). The code gives up on that last one
after a day in which the device could not send its work, and says so in the
workstream.

## The checks

Two static computers meet the needs the run asks for and one meets what it
started with; a run may switch twice and be recovered once. Results with TLC
`2026.12.16` (the pinned jar), 14 cores:

| Check | What is broken | Result |
|---|---|---|
| `safety` | nothing: three faults (a crash, a lost connection, a control-plane restart) | pass: 1,424,353 states, 6 s |
| `safety-ephemeral` | nothing: one fault, and a host that makes devices | pass: 596,359 states, 3 s |
| `liveness` | nothing: two faults | pass: 275,890 states, 29 s |
| `liveness-ephemeral` | nothing: one fault, and a host that makes devices | pass: 596,359 states, 128 s |
| `reaches_two_moves` | nothing: a run that moved twice and completed must be reachable | breaks `NeverMovesTwiceAndCompletes` in 21 steps |
| `no_fence` | a push is taken without checking the lease | breaks `StaleWritesRejected` in 6 steps |
| `adopt_any` | a reconnecting computer keeps its lease, whichever process it is | breaks `ReconnectKeepsOnlyOwnLease` in 5 steps |
| `commit_before_seal` | the lease moves as soon as the target is ready | breaks `SwitchStopsTheOldHarness` in 7 steps |
| `seal_without_push` | the source stops, but leaves uncommitted work behind | breaks `SwitchMovesTheWork` in 9 steps |
| `seal_no_switch_id` | a package counts for any switch of the lease, not the one it was made for | breaks `SwitchStopsTheOldHarness` in 13 steps |
| `commit_stale_target` | the target is trusted as it was when it became ready | breaks `ReconnectKeepsOnlyOwnLease` in 11 steps |
| `commit_two_steps` | the old lease ends in one transaction and the new one opens in the next | breaks `LeaseMatchesStatus` in 9 steps |
| `commit_ended_lease` | the move does not check that the lease that asked is still live | breaks `OneActiveHolder` in 12 steps |
| `switch_in_memory` | a control plane that restarts has forgotten the switch | breaks `SealedMovesOrResumes` in 14 steps |
| `land_on_target_only` | only the switch's own target restores the package, not a later computer | breaks `SwitchMovesTheWork` in 13 steps |
| `claim_not_transferred` | the target stays kept for the switch, which is over | breaks `LeasedDeviceIsKept` in 8 steps |
| `commit_keeps_needs` | the run's needs are not updated by the move | breaks `RunsWhereItFits` in 8 steps |
| `destroy_without_rescue` | a made device is destroyed with work that is nowhere else | breaks `PlatformDestroysNoWork` in 12 steps |
| `gone_keeps_lease` | a device that is gone frees its id while a lease still names it | breaks `RunsWhereItFits` in 11 steps |
| `forget_on_abort` | an aborted create is forgotten, not awaited and destroyed | breaks `NoOrphanDevice` in 16 steps |
| `no_reaper` | made devices nobody uses are never destroyed | breaks `NoOrphanDevice` in 11 steps |
| `no_deadline` | a switch that cannot finish is never rolled back | breaks `SwitchSettles` in 17 steps |
| `no_resume` | a source that stopped its harness is not told to carry on after a rollback | breaks `SealedMovesOrResumes` in 12 steps |

`switch_in_memory` is the control plane restarting in the middle of a switch:
the source has stopped its harness and asks what came of it, and a server that
kept the switch in memory can no longer say.

## The rules

| Rule | In plain words |
|---|---|
| `OneActiveHolder` | At most one computer holds the run, also across a switch. |
| `LeaseMatchesStatus` | A running run has a live lease, and no other run has. |
| `ReconnectKeepsOnlyOwnLease` | A restarted worker never keeps its previous process's lease ([`../LeaseHolder.tla`](../LeaseHolder.tla)). |
| `LiveLeaseIsHeld` | A connected computer with a live lease is executing it, or is about to hear of it. |
| `StaleWritesRejected` | The computer a run left can no longer push to its branch. |
| `SwitchMovesTheWork` | A run never finishes without the work it moved with, whichever computer it ends on. |
| `SwitchStopsTheOldHarness` | The old harness has stopped before the lease moves. |
| `RunsWhereItFits` | A run is on a computer that meets the needs recorded for it. |
| `LeasedDeviceIsKept` | A device is never torn down under a live lease. |
| `PlatformDestroysNoWork` | Work that exists nowhere else is never destroyed by the platform. |
| `SwitchSettles` | A switch commits or rolls back in the end. |
| `SealedMovesOrResumes` | A computer that stopped the harness never waits for ever: the run moved, carries on there, or ended. |
| `QueuedIsPlaced` | A run that waits is placed in the end. |
| `NoOrphanDevice`, `FinishedLeavesNothing` | A made device nobody uses goes away, and a finished run leaves none behind. |

`reaches_two_moves` is not a rule. It must break: it shows that the checks
above do reach a run that moved twice and completed.

## Assumptions and what it leaves out

- **A package is whole or refused.** The code compares its SHA-256 and
  renames it into place before the transaction; the model has no torn package.
- **A computer that can open the package comes back.** It is sealed to every
  computer approved at the time of the move and kept for seven days. The code
  makes a run wait for such a computer; the model's targets always can.
- **The harness ends its turn or is stopped.** The code gives it 60 seconds.
  An agent that ends its turn before it is told the computer is ready has
  finished its run, and the switch rolls back.
- **A package that no longer applies cleanly** (the branch moved on since) is
  kept under refs of its own on the target, and the agent is told. The model
  counts that as landed.
- **The old checkout stays on the source**, already packed, so the model's
  source is clean after `Seal`.
- **Left out:** which computer is chosen ([`../routing`](../routing/README.md)),
  the lease table's own races ([`../leases`](../leases/README.md)), and what is
  inside the conversation.

## Pin

At `1dfd5444`, `lease_fence.rs` also ends the lease of a run without progress
for an hour (`park_stuck`). It leaves a run alone while a switch is under way,
so no step here changed.

At `2b72ac05`, the query for a run's last progress in `lease_fence.rs` moved into a
function that review turns share. It reads the same, so no step here changed.

At `e805779e`, `lease_fence.rs` ends a lapsed lease in the transaction that interrupts
its run, and leaves a run whose completion was taken to the sweep that ends it.
`lease.rs` hands a completion to `completions.rs`, which repeats it until it is
confirmed. `move_lease` is unchanged, a moved lease is still refused like any other
that is not active, and that answer makes the old computer drop what it kept, so no
step here changed.

At `8e8b6c42`, `gone` and `drain_failed` take the lock on held devices and those of the
workstreams with a run on the device before they write its row, the order
`move_lease` has. Without that the two could wait for each other. Each is still one
transaction that ends the lease with the device, so no step here changed.

At `0a5c1c3c`, `choose` picks by load before special tools when ranking decides, and
the record of a move says what ranking would have picked. The model lets the switch
pick any computer that fits, and the slot, the claim and the commit are as they
were, so no step here changed.

At `9f5b26b5`, `made_devices.rs` has one more built-in template and `devices/mod.rs`
one more driver, for Firecracker machines. They are made, stopped and destroyed by
the same steps as every made device, so no step here changed.
