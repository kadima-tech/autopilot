# Worker lease model (TLA+)

A TLC-checked model of one workstream run's lease, between the control
plane's `leases` table and the workers that run it. CI runs every check below
on each pull request (`Formal models`, [`../README.md`](../README.md)). What
the pilot found: [`docs/research/worker-lease-tla-pilot.md`](../../docs/research/worker-lease-tla-pilot.md).
How an agent rechecks it after a change: [`skills/verify-worker-lease`](../../skills/verify-worker-lease/SKILL.md).

## Run it by hand

Install Java 11 or later and the pinned `tla2tools.jar` as
[`../README.md`](../README.md) says, then, from the repository root:

```sh
verification/leases/check.sh            # every check
verification/leases/check.sh fixed      # one check
verification/leases/check.sh --list     # the checks and what each must give
```

Each line says whether the check gave what it must and which rule broke, and
in how many steps. TLC's full output, with the counterexample, is in
`verification/leases/out/<check>.out` (git-ignored). TLC searches breadth
first and stops at the first broken rule, so the trace is a shortest one.
The pilot's traces are in [`traces/`](traces), with the trace of
`finding-double-interrupt` from the split interruption, before #1044 fixed it,
and of `finding-late-interrupt`.

## The checks

The model has nine switches for the fixes of the findings
(`FixKeyByLease`, made in #931; `FixRecoverFinished`, made in #930;
`FixInterruptOnce`, made in #1044; `OneActiveIndex`, the unique index
`leases_one_active_idx` that replaced #1044's check in the grant;
`FixInterruptCurrent`, made with it; `FixGrantChecksDevice`, the grant's
look at the device it leases to; `FixRepeatComplete`, the worker's repeated
completion; `FixSweepTaken`, the sweep for runs that did not end; and
`FixOneTransaction`, the expiry that interrupts its run in the same
transaction) and one for a bug put into the code (`Mutation`). `MaxFails`
bounds the writes the database refuses while the control plane goes on. `fixed` is today's code, every switch on; the
past bugs run on it, so the rule a mutation breaks is broken by that mutation
alone. A `finding-*` check turns a fix back off and must keep breaking its
rule: it is the regression check for that fix.
Results with TLC `2026.12.16` (the pinned jar), 14 cores, worker symmetry:

| Check | What it is | Result |
|---|---|---|
| `fixed` | Today's code | pass: 74,114,997 states, 1,193 s on a busy computer |
| `device-goes` | Today's code while a made device goes away at any step (`MaxGone = 1`). A check of its own with `MaxRecoveries = 1`, because this makes the search about four times as large | pass: 6,453,669 states, 96 s on a busy computer |
| `write-refused` | Today's code while the database refuses one write (`MaxFails = 1`), with `MaxRecoveries = 1` | pass: 2,657,372 states, 49 s |
| `interrupt-once-alone` | Today's code without `OneActiveIndex` and `FixInterruptCurrent`: `FixInterruptOnce` alone closes the finding | pass |
| `finding-double-interrupt` | The code before #1044 (regression check for its fixes), `OneActiveLease` only | breaks `OneActiveLease` in 14 steps |
| `finding-late-interrupt` | The same with only the index added: the database keeps the second lease out, but the held run is queued again | breaks `HeldRunNotQueued` in 13 steps |
| `finding-lease-on-gone-device` | The grant without its look at the device (`FixGrantChecksDevice` off) | breaks `NoLeaseOnGoneDevice` in 3 steps |
| `as-is` | The code before #930 | breaks `CompletedRunNotRerun` in 9 steps |
| `finding-rerun-after-restart` | `recover` before #930 | breaks `CompletedRunNotRerun` in 6 steps |
| `finding-stale-cancels-new-turn` | The worker before #931 (turns keyed by run) | breaks `PlatformNeverEndsARun` in 15 steps |
| `finding-adopt-by-run-id` | The worker before #931 (hello lists run ids) | breaks `HeldLeaseIsRunning` in 10 steps |
| `finding-completion-sent-once` | The worker sends a completion once (`FixRepeatComplete` off) | breaks `FinishedTurnNotRedone` in 6 steps |
| `finding-ending-not-swept` | A run whose ending could not be written is left for the next restart (`FixSweepTaken` off, `MaxFails = 1`) | breaks `RunningRunGoesOn` in 6 steps |
| `finding-expiry-in-two-steps` | A lease expires in a statement before its run is interrupted (`FixOneTransaction` off, `MaxFails = 1`) | breaks `RunningRunGoesOn` in 6 steps |
| `M1_disconnect_expires` | 64c55b9f put back | breaks `PlatformNeverEndsARun` in 3 steps |
| `M2_adopt_any` | 6d7de538 put back | breaks `HeldLeaseIsRunning` in 4 steps |
| `M2_adopt_any-restart` | the same, `ReconnectKeepsOnlyOwnLease` only | breaks it in 4 steps (grant, restart, hello) |
| `M3_complete_two_steps` | b1e15ea2 (completion) put back | breaks `HeldLeaseIsRunning` in 6 steps |
| `M3_complete_two_steps-rerun` | the same, `CompletedRunNotRerun` only | breaks it in 8 steps |
| `M3b_expire_no_held_guard` | b1e15ea2 (expiry guard) put back without `FixInterruptCurrent`, which took the guard's place | pass: **not caught** (the unguarded branch is never reached) |
| `M4_shutdown_cancels` | 7b6b7085 put back | breaks `NoWorkLost` in 4 steps |
| `N_takes_a_repeat_again` | A repeated completion is taken like the first one | breaks `EndsOnce` in 9 steps |
| `S_fence_ignores_epoch` | sanity: the fence ignores the epoch | breaks `StaleWritesRejected` in 10 steps |

`as-is`, `finding-late-interrupt` and `finding-double-interrupt` name the one
rule they are about, because the older code breaks the new rules too.

Splitting the interruption made the older checks' traces longer (an
interruption now takes steps of its own) but changed no verdict. Rechecked for
#1044: two traces are a step shorter than before, and no verdict changed.

## Finding (fixed in #1044): two interruptions of one lease lease the run twice

`finding-double-interrupt`, trace in
[`traces/finding-double-interrupt.txt`](traces/finding-double-interrupt.txt).
In the code's words, with the trace's state numbers:

1. (2) w1 is granted lease 1 of run R; (3) its socket drops; (4) lease 1
   lapses (`expires_at <= now()`) before the expiry loop next runs.
2. (5) w1 reconnects. Its hello's `adopt` reads lease 1 as active and
   lapsed, and calls `interrupt_lease(R)`.
3. (6) Meanwhile the expiry loop's `expire` marks lease 1 expired, finds no
   other active lease of R and R not finished, and also calls
   `interrupt_lease(R)`. Two interruptions of the same lease are in flight.
4. (7, 8, 11) adopt's interruption runs: nothing left to expire,
   `record_run_interruption`, then `run.interrupted`, which the projector
   turns into `recovering`.
5. (12) Dispatch re-leases R: lease 2 to w1, `run.leased`, R is `leased`.
6. (9, 10, 13) The expiry loop's interruption reaches its own
   `run.interrupted`. The projector sets R to `recovering` whatever its
   status, so a run with an active lease is queued again.
7. (14) Dispatch leases R again: lease 3 to w2. Leases 2 and 3 are both
   active, and two workers run R on one branch.

Each step was checked against the code (`lease_fence.rs` `adopt`, `expire`,
`interrupt_lease`, `note_interruption`; `projector.rs` on `run.interrupted`;
`workstream_grant.rs` `claim_candidate` and the lease insert, which takes
`epoch = max + 1` and did not look for an active lease). The window is a
lease lapsing shortly before the expiry loop runs, and dispatch re-leasing
between the two `run.interrupted` appends.
[`apps/server/tests/lease_interrupt_once.rs`](../../apps/server/tests/lease_interrupt_once.rs)
replays the trace against the real `adopt` and `expire` on a real database:
a row lock queues `expire` ahead of `adopt`, and a one-connection pool holds
`adopt` between its lease update and its `run.interrupted` while dispatch
re-leases the run. Before #1044 the run ended with two active leases.

Two switches close it, and a third keeps a late interruption harmless:

- `FixInterruptOnce`: only the caller whose update moved the lease out of
  `active` goes on to interrupt the run. `expire` makes that update itself;
  `adopt` expires the lease it saw by id (`interrupt_lease`) and stops when
  no row changed; `recover` sees no active lease and goes straight on
  (`interrupt_run`). `interrupt-once-alone` shows this alone closes the
  finding, including a control-plane crash between any two statements of an
  interruption: `recover` closes each of those gaps.
- `OneActiveIndex`: the unique index `leases_one_active_idx` on `leases
  (run_id) where status = 'active'` refuses a second active lease, whichever
  code inserts it. `lease_fence::open_lease` inserts `on conflict do nothing`,
  so a grant that meets one gets no row, also when the other grant has yet to
  commit, and the claim leaves the run as it is (`GrantError::Held`). It is
  defence in depth: with `FixInterruptOnce` on, `Grant` never meets an active
  lease. It does not replace that fix: with the index alone the late
  `run.interrupted` still queues a run that a worker holds
  (`finding-late-interrupt`).
- `FixInterruptCurrent`: `interrupt_run` takes the workstream's lock and
  writes nothing when the run finished or has a later lease than the one that
  was lost. The projector sets `recovering` on any `run.interrupted` that does
  not keep its lease, whatever the run's status, so the event must not be
  written for such a run. This is not only defence in depth: before it, a run
  the user cancelled whose device then went away (`end_with_device`) was set
  back to `recovering` and ran again. The model has no user cancel; the test
  `a_cancelled_run_whose_device_goes_away_stays_cancelled` in
  `lease_interrupt_once.rs` has it.

## Finding (fixed): a lease on a made device that is already gone

`finding-lease-on-gone-device` breaks `NoLeaseOnGoneDevice` in three steps:
(2) the made device w1 goes away and its lease, if any, ends with it
(`end_with_device`); (3) dispatch, which chose w1 from a snapshot taken before
that, grants it the run. Nothing ends that lease until its 60 s are over, so
the run waits a minute for a computer that no longer exists.

`FixGrantChecksDevice` closes it: `open_lease` reads the device's row
`for share` in the statement that inserts the lease and inserts nothing when
the device is draining or gone. When both happen at once the lock puts them in
order: the grant waits and sees that the device went, or the device waits and
then ends the new lease. The tests
`a_made_device_that_is_draining_or_gone_is_not_given_a_lease` and
`a_grant_and_the_end_of_its_device_at_once_leave_no_lease` in
`lease_interrupt_once.rs` have both orders.

## Findings (fixed): a run that ended without its ending

Three gaps left a finished run without an ending, or did its work twice. Each
has a `finding-*` check and a test that failed before the fix.

- `finding-completion-sent-once`: the turn ends while the socket is down, so
  its one `complete` is dropped. On the next hello the lease lists no turn,
  adopt interrupts the run, and the finished work is done again. Now the
  worker keeps the message (`completions.rs`), lists its lease in
  `activeLeases`, and repeats it until `complete.ok`. A repeat of a completion
  that was taken is confirmed and ends nothing; `N_takes_a_repeat_again` shows
  what happens without that. The tests are `completion_delivery.rs` in the
  server and `a_turn_that_ends_while_disconnected_…` in the worker's
  `control.rs`.
- `finding-ending-not-swept`: the completion is taken and the lease is over,
  and then writing the run's ending fails. No lease is left to lapse, so the
  run stays running until a restart. Now `finish_taken` tries again every ten
  seconds.
- `finding-expiry-in-two-steps`: `expire` ends the lease, and interrupting the
  run fails. Again no lease is left and nothing looks at the run. Now both are
  one transaction, and the lease stays active for the next round.

## The rules

| Rule | In plain words |
|---|---|
| `OneActiveLease` | The control plane never holds two active leases for one run. |
| `HeldRunNotQueued` | A run with an active lease is not waiting for a computer. |
| `NoLeaseOnGoneDevice` | No run is held by a made device that is gone, or that failed and is draining. |
| `StaleWritesRejected` | A worker's message is only ever applied to the lease it was sent under. |
| `CompletedRunNotRerun` | Once the control plane has taken a run's completion, the run is never queued or leased again. |
| `EndsOnce` | A completion ends its run once, however often it is sent. |
| `FinishedTurnNotRedone` | A turn that ended is not run again while its lease lives and the worker process that ran it is still there. |
| `RunningRunGoesOn` | A running run is held by a worker, or something under way or stored will end it or queue it again. |
| `PlatformNeverEndsARun` | A run is never stalled or cancelled by anything but the user, and never failed unless its harness failed. |
| `NoWorkLost` | A turn that ends, rather than dying with its process, has pushed its work to the branch. |
| `ReconnectKeepsOnlyOwnLease` | A restarted worker never keeps its previous process's lease ([`../LeaseHolder.tla`](../LeaseHolder.tla)). |
| `HeldLeaseIsRunning` | A live lease on a connected worker, once its hello's adopt has run, is one that worker process is running, about to receive, or has completed and is still reporting. |

## What it covers

Coverage, last confirmed against the code at commit
**`e5388891d1062555a1aaf4a6aeb6c5aa07d517c2`** (#931, the worker keys its
turns by lease, merged with main):

| Model action | Code |
|---|---|
| `Grant` | `apps/server/src/domain/workstream_grant.rs` (`claim_candidate`, `grant`), `lease_fence.rs` `open_lease` (one insert: `epoch = max + 1`, and no row while the run has an active lease, `OneActiveIndex`, or when the made device is draining or gone, `FixGrantChecksDevice`), `leases_one_active_idx` in `crates/contracts/data/database/migrations.sql`, `dispatch.rs` (a slot counts active leases). |
| `ServerTakesMessage` | `apps/server/src/domain/worker_hub.rs` (`fenced`, `run_message`, `confirm`, `refuse`), `lease_fence.rs` (`fence_lease`, `fence_lease_ending`), `completions.rs` `has_ended` |
| `FinishRun` | `worker_hub.rs` `complete_run` → `run_completion.rs` `complete_run` (its run row and end event, after the capture step), one attempt at a time (`completions.rs` `Finishing`) |
| `FinishFails`, `SweepTaken` | `worker_hub.rs` `finish_taken`, at boot and every ten seconds, over `lease_fence.rs` `taken_completions` |
| `Lapse`, `Expire` | `lease_fence.rs` `expire`: one transaction per lapsed lease, which ends it and interrupts its run (`FixOneTransaction`); the loop is in `worker_hub.rs` `run_expiry` |
| `ExpiryFails` | the same before `FixOneTransaction` |
| `InterruptAtOnce` | `lease_fence.rs` `interrupt_lease` and `interrupt_run`, one transaction: adopt's expires the lease it saw by id and stops when no row changed, and nothing is written when the run finished or has a later lease |
| `InterruptStep` | the same with `FixOneTransaction` off, one statement per step: adopt's `interrupt_lease` expires the lease it saw by id and stops when no row changed (`FixInterruptOnce`); then `interrupt_run`, where `expire` and `recover` start: stop when the run finished or has a later lease (`FixInterruptCurrent`), `record_run_interruption` (reads the recoveries), `run.interrupted` (the projector's `recovering`), then `park_run` or the requeue update (only `runtime_id`, not modelled). |
| `ServerRestart` | `worker_hub.rs` `recover_leases` → `lease_fence.rs` `recover`; a taken completion (stored on its lease by `fence_lease_ending`) is left to the sweep, not requeued (`FixRecoverFinished`, #930); interruptions in progress are lost wherever they stopped |
| `Connect` | `worker_hub.rs` hello (the worker is live before adopt runs) → `lease_fence.rs` `adopt` (incarnation, `activeLeases`, which also lists the leases of kept completions, lapsed), which starts an interruption |
| `DeviceGoes` | `apps/server/src/domain/made_devices.rs` `drain_failed` and `gone` → `lease_fence.rs` `end_with_device`, one transaction |
| `Disconnect` | `worker_hub.rs` socket close (workstream leases left to the TTL); `lease.rs` `LeaseSink::send` dropping messages |
| `WorkerTakesLease` | `apps/worker/src/control.rs` `"lease"` → `handle_lease` (`shared.active.insert(lease_id, …)`) |
| `WorkerHearsStale` | `control.rs` `"error"` (the error carries the refused `leaseId`; only that lease's turn is cancelled, and a completion kept for it is dropped) |
| `WorkerHearsConfirmed` | `control.rs` `"complete.ok"` |
| `RepeatComplete` | `apps/worker/src/completions.rs` (`send_all` after a hello, `repeat` every five seconds) |
| `Heartbeat` | `apps/worker/src/lease.rs` heartbeat ticker in `run_lease_with` |
| `TurnEnds` | `lease.rs` `run_lease_with` (push, then `complete`, which `LeaseSink::complete` keeps), `control.rs` `handle_lease` (`active.remove(lease_id)`) |
| `Shutdown`, `Restart` | `lease.rs` (`shared.stopping`: push, no `complete`), `apps/worker/src/main.rs` shutdown, `state.rs` `incarnation` |

Bounds: 1 run, 2 workers, `MaxRecoveries = 2` (the code has 3), one restart
per worker, one control-plane restart, one dropped socket per worker, at most
3 messages in flight per direction. Every rule is checked over every order of
the steps within those bounds.

## Assumptions and what it leaves out

- **Atomic steps.** Each SQL statement is one step, and so are the few that
  run together with nothing in between that the model cares about.
  An interruption is one step as well, since it is one transaction
  (`FixOneTransaction`); the checks with that switch off split it into its
  statements (`InterruptStep`), which other steps and a control-plane restart
  interleave.
  Still single steps here: `recover`'s scan at boot (no worker is let in
  until it finishes), `adopt`'s read and decision, and the grant (its epoch
  read, lease insert and `run.leased`; one claim per run at a time, by
  `IN_FLIGHT`).
- **What a hello says about its computer** is left out. Storing it is one
  transaction of its own, before the hello adopts any lease, and it touches no
  lease or run.
- **Kept completions live in the worker's memory.** A worker process that dies
  with one loses it, and the run is recovered and done again (`Restart`). A
  worker that shuts down does not send what it still keeps.
- **Giving up.** After eight failed attempts the control plane ends the run as
  failed, with the reason. The model has one refused write, so it never gets
  there.
- **Callers.** Each caller (the expiry loop, `recover`, each worker's hello)
  runs one interruption at a time, and a worker's second hello waits for its
  first one's adopt.
- **Time.** There are no clocks. A lease "lapses" only while nobody renews it:
  its socket is down, its process restarted, or its turn is gone and no
  lease or `complete` for it is in flight or kept. A lapse while the worker is
  connected and heartbeating every 5 s (TTL 60 s) is left out, so a stalled
  control plane or event loop is not modelled.
- **An unused device that drains** (`settle`, `give_way_in`) keeps a lease that
  was granted at that very moment; the run works on until the device is gone,
  which ends the lease. The model has only the drains that end leases.
- **One run.** No other runs, so slots, fairness between sources and the
  per-workstream "one run in flight" rule are not checked.
- **Left out:** user cancel and steering (`run_steering_interrupts`, the
  #856 double run), the chat turns of other surfaces, git contents and push
  refusal (`unpushedHead`, `pushRefused`), credentials, checkout leases and
  `/api/git` tokens, the capture step itself, and liveness ("every run
  eventually ends"). A crashed worker's unpushed work is not tracked.
- **Mutations are re-expressions.** Bugs 1, 2 and 3 were fixed in the
  TypeScript API, which is gone. Each mutation puts the old behaviour back
  into today's Rust design as closely as the model allows; each is
  described in `WorkerLease.tla` beside the step it changes.

## Reading a result

A broken rule on `fixed` or a mutation that no longer breaks its rule means
the model and the code have parted, or the code changed. Replay the trace
against the real code, one step per action, before believing either way:
if a step cannot happen in the code, the model is wrong. The pilot's two
replays are in `traces/replay-*.txt`; they were scratch tests that were not
committed.

#930: `recover` now finishes a run whose completion was taken (the `complete` message is stored on the ended lease), so `FixRecoverFinished` describes the code. `fixed` was rechecked after that change (25,036,528 states, pass) and `finding-rerun-after-restart` still breaks `CompletedRunNotRerun` in 6 steps. The regression test is `apps/server/tests/lease_recovery.rs`. The coverage commit above was not moved.

#1044: adopt interrupts a run only when its own update ended the lease, and no lease is granted while the run has an active one, so `FixInterruptOnce` and `FixGrantNeedsNoLease` describe the code and `finding-double-interrupt` turns both off as the regression check. The regression test is `apps/server/tests/lease_interrupt_once.rs`. The pin in `verification/models.json` moved to `14ddc6eb`; the `Grant` and `InterruptStep` rows above were confirmed there.

#1041–#1051: the pin moved to `699cf43a` after the covered code changed without touching the protocol. The hello's `ok` now carries the worker's `ap` toolbelt (`worker_hub.rs`, `control.rs`), `autopilot-worker tool` reads the runtime secret (`main.rs`), a completion reports the commit its checkout started from (`baseSha`) and keeps a chat's output file out of commits (`lease.rs`), canvas runs push before `complete` like any other run, a node turn on its own branch has its worktree released when it ends (`worker_hub.rs`), and `workstream_grant.rs` changed which tool endpoints a lease names. Grant, fence, expiry, adoption, recovery and the push-then-complete order are as the rows above say; `fixed` and every broken variant were run uncached on the merged model tree and gave what they must.

The dispatch queue walk: the pin moved to `81010d49`. `dispatch.rs` used to read only the oldest 50 queued runs and now walks all of them, oldest first, asking each computer about a run once per pass. That changes which run a free slot is offered, which this model leaves out (one run, no fairness); what a grant does is as the `Grant` row says.

Kept desktops across a restart: the pin moved to `08e9bd9e`. `main.rs` reads the kept desktops back before its startup sweep, and `worker_hub.rs` also sends `desktops.release` to a worker sharing the data directory. Neither touches a lease: a restarted worker still has a new incarnation and keeps none of its old process's leases, as `Restart` and `Connect` say.

Device facts: the pin moved to `77f91796`. A hello now also carries what the worker measured about its computer and which desktop drivers it has; `worker_hub.rs` records them after the runtime's row and logs a failure instead of refusing the hello, and `control.rs` sends the hello again when they change, as it already did for a changed harness list. A repeated hello adopts the leases it lists exactly as before. No lease row, epoch, heartbeat, expiry, recovery or completion step changed, so the rows above still hold and the model is unchanged.

Placement by needs: the pin moved to `90b9e2e2`. `dispatch.rs` now starts from the waiting jobs, and `workstream_grant.rs` checks the one computer that would get a run (`clear`: its needs, account, sandbox, vault, checkout) both before it is chosen and again in the claim. `worker_hub.rs` keeps whose turn it is per computer and logs a pass that failed. The claim still ends in the same `open_lease`; no epoch, fence, heartbeat, expiry, adoption, recovery or completion step changed, so the rows above still hold. Which computer a job gets is the subject of [`../routing`](../routing/README.md).

Guessed needs: the pin moved to `a3b789dc`. `run_completion.rs` stores the folders a run changed in the update that already stored its summary, and `workstream_grant.rs` reads the base branch's refs from a shared list. Neither touches a lease.

Switching computers: the pin moved to `eb1f65d3`. A run can now move while it runs: `lease_fence.rs` `move_lease` ends its lease as `moved` and opens the next epoch on another computer in one transaction, over the same `open_lease`. To this model that is an ended lease followed by a grant with nothing in between, and `OneActiveLease` and the fence treat a `moved` lease like any other that is not active. What a move adds (when the old harness stops, a restart in the middle, where the work goes) is the subject of [`../switch`](../switch/README.md). `lease.rs` can start its harness more than once under one lease, and pushes and completes only after the last one; while a package is on its way, `control.rs` leaves a stale-epoch error for the move's own answer to settle. `dispatch.rs` counts runs on their way to a computer as held slots.

Phones on USB: the pin moved to `9aea48f7`. The worker socket also carries which phones are connected, who may use them and `ap device` calls (`worker_hub.rs`, `control.rs`), and a harness starts with the address of its run's phones (`lease.rs`). `move_lease` moves the run's phones in its own transaction and stops, with the old lease still active, when one it needs is not there. No epoch, fence, heartbeat, expiry, adoption, recovery or completion step changed. Who holds a phone is the subject of [`../attached`](../attached/README.md).

Emulators and simulators: the pin moved to `de226f5d`. Dispatch also reads which of them a computer can make (`dispatch.rs`). No epoch, fence, heartbeat, expiry, adoption, recovery or completion step changed.

One active lease in the database: the pin moved to `1738f539`. The unique index `leases_one_active_idx` took the place of the check inside `open_lease`'s insert, so the switch `FixGrantNeedsNoLease` became `OneActiveIndex`; `interrupt_run` writes nothing for a run that finished or was leased again (`FixInterruptCurrent`), which replaced `expire`'s own `held` guard. The new rule `HeldRunNotQueued` and the check `finding-late-interrupt` show why the index alone is not enough. `claim_run` reads the run once it is the only claim of it in the process, so a claim that waited no longer acts on an old status.

Delegations: the pin moved to `cd9b3c51`. `run_completion.rs` marks a run that hands its work on in the transaction that already recorded its ending, and settles a ticket after the next message is delivered; what comes of an ending is modelled in [`../delegation`](../delegation/README.md). No epoch, fence, heartbeat, expiry, adoption or recovery step changed.

Runs that get nowhere: the pin moved to `1dfd5444`. `lease_fence.rs` `park_stuck` expires the lease of a run without progress and parks the run in one transaction, holding the workstream's lock (so no later epoch can exist, and `interrupt_run`'s check for one is not needed), and `worker_hub.rs` then tells the worker to stop and keep its work. To this model that is a `Lapse` whose interruption parks at once: a parked run has no active lease and a late message from its worker is refused like any other for an expired lease. The one difference is that the model parks only when the recoveries are spent. No epoch, fence, heartbeat, adoption, recovery or completion step changed.

A hand-off's card: the pin moved to `20509074`. When a ticket's next step could not start, `run_completion.rs` opens the workstream again and writes the approval, its card and the delegator's report in one transaction. That happens after the run's own completion is stored, so no lease, epoch or completion step changed.

The answer to that card: the pin moved to `1b15ee26`. `resolve_handoff` in `run_completion.rs` stores the user's decision and takes the card away in one transaction, and starts the next step after that; a start that was cut short is repeated. It runs long after the run has completed, so no lease, epoch or completion step changed.

No lease on a device that is gone: the pin moved to `de099777`. `open_lease` locks the made device's row in its insert and gives no row when the device is draining or gone (`FixGrantChecksDevice`), which `move_lease` shares: such a move is undone as a whole, with the old lease still active. The new action `DeviceGoes`, the rule `NoLeaseOnGoneDevice` and the checks `device-goes` and `finding-lease-on-gone-device` cover it, and `made_devices.rs` is covered code now.

A next run that is owed: the pin moved to `857dba11`. The transaction in `run_completion.rs` that records a run's ending also stores that it owes the start of the next run, and takes the workstream's lock first. The start that follows is repeated when it was cut short. The run is over by then, so no lease, epoch, fence or completion step changed.

Reviews: the pin moved to `2b72ac05`. `run_completion.rs` also records in the transaction of a run's ending that its change goes to review, and `worker_hub.rs` waits for the plugins to load before it finishes a run it took over at boot, and ends review turns without progress, which hold no run's lease. In `lease_fence.rs` only the query for a run's last progress moved into a function that review turns share. What a review does is modelled in [`../delegation`](../delegation/README.md). No epoch, fence, heartbeat, expiry, adoption or recovery step changed.

Nothing lost when a run ends: the pin moved to `e805779e`. The worker keeps a completion until the control plane confirms it, a run whose ending could not be written is finished without a restart, and a lease ends in the transaction that interrupts its run (`FixRepeatComplete`, `FixSweepTaken`, `FixOneTransaction`). The three findings above, the rules `EndsOnce`, `FinishedTurnNotRedone` and `RunningRunGoesOn`, and the check `write-refused` came with it, and both `completions.rs` files are covered code now. With `FixOneTransaction` on, an interruption is one step; the checks for findings about its statements turn it off.

Turns that take another pass: the pin moved to `911b70b5`. `worker_hub.rs` hands the end of a review or discovery turn to `node_turns::complete`, which starts the same turn again when it was sent a message it has not read, and the turn's workspace stays on the worker until its last pass ends. These turns hold no run's lease; [`TurnMessages`](../delegation/TurnMessages.tla) checks their messages. No epoch, fence, heartbeat, expiry, adoption or recovery step changed.

A question to the user: the pin moved to `4d88df43`. A run that completes while the user still has to answer its question goes to no review and opens no change (`run_completion.rs`); the same transaction as before hands its delegation on. What becomes of the answer is modelled in [`../delegation`](../delegation/README.md). No lease, epoch, fence or completion step changed.

Waiting reasons on screen: the pin moved to `e70fc081`. When `dispatch.rs` writes a new reason why a run waits, it now also publishes a stream hint for the run's workstream, in the same transaction, so that clients read it again. Which run a computer gets is decided as before. No epoch, fence, heartbeat, expiry, adoption or recovery step changed.

Locks in one order: the pin moved to `aca4ccbc`. Before `made_devices.rs` says that a device failed or is gone, it takes the lock on held devices and those of the workstreams with a run on it (`lease_fence.rs` `lock_workstreams_on`), so that it cannot deadlock with a run that moves away. The lease still ends in the transaction that ends the device. No epoch, fence, heartbeat, expiry, adoption or recovery step changed.

Ranking by load and checkout: the pin moved to `a1593a48`. `dispatch.rs` compares every free computer that fits a run, may give it to another one than the one whose turn it was, and keeps on the placement what it saw. With ranking on it also leaves a run whose workspace is still being prepared for a later pass. That changes which computer is asked to claim a run, which this model leaves open; the claim itself, `workstream_grant.rs` and `lease_fence.rs` did not change. The order is the subject of [`../routing`](../routing/README.md).

Micro-VMs: the pin moved to `9f5b26b5`. `made_devices.rs` knows one more built-in template, `control.rs` reads which devices the computer can make from one list of every driver, and `main.rs` has the commands that run a Firecracker machine and the agent inside it. The worker in such a machine is a worker like any other and holds its leases itself. No epoch, fence, heartbeat, expiry, adoption or recovery step changed.
