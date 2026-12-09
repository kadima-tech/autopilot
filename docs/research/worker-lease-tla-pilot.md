# Pilot: a hand-run TLA+ model of worker leasing

The pilot that [`formal-verification-agent.md`](formal-verification-agent.md)
(#868) recommended: one TLA+ model of the workstream run lease, checked with
TLC by hand, with past lease bugs put back as mutations. The model and how to
run it are in [`verification/leases/`](../../verification/leases/README.md);
the verify skill an agent follows after a change is
[`skills/verify-worker-lease`](../../skills/verify-worker-lease/SKILL.md).
Nothing here runs in CI or blocks a ticket or a merge. There is no plugin and
no Lean or Bend work, and lease behaviour is unchanged.

**Verdict.** The model is faithful enough to trust for what it covers. With
the past bugs put back, it caught four of five, each with a trace of 3 to 7
steps. It also found three problems in today's code, and two of them were
reproduced on the real code. **Do not build the plugin yet.** The pilot
answered "can a model catch real lease bugs" (yes). It has not answered
whether the model stays in step with the code at an acceptable cost, and that
was the other half of the success test.

## How it was made

pstack (`cursor/plugins`, `pstack/`, commit `aa9d1dfe`, MIT) was used as
prompts, not as a runtime:

- `/create-formal-verification-skill` set the procedure: choose the target
  from the code, keep each indivisible step in the code as one action, show
  every rule failing on a broken variant, keep findings as findings, record
  the coverage and a sync commit, and leave a project-local verify skill.
- `/statechart` set how results are read: rules as invariants, `Next` as
  named actions, a no-op end state, shortest bug paths in plain words, and
  "replay each bug path against the real code; if it does not occur, the
  model is wrong until proven otherwise". Its script (Node and mise) was not
  run. TLC was run directly, and the traces below were told by hand.
- `/maintain-formal-verification-skill` is what the verify skill points to
  for upkeep after merges. It was not exercised, because no change has been
  merged since the sync commit.

Tooling: a Temurin 21 JRE and `tla2tools.jar` (TLA+ `v1.8.0` release, which
reports itself as TLC `2026.12.06.053005`), installed in the run's toolchain
directory. The full check takes about 2.5 minutes on 16 cores, most of it in
the two passing runs (25 million states each).

The model is 450 lines of TLA+ and covers one run, two workers and both
sides of the protocol. On the server: grant and epoch, the fence and renew,
the fence that ends a lease on `complete`, expiry, adoption after a hello,
recovery after a restart, and the completion task. On the worker:
`handle_lease`, heartbeats, push then `complete`, shutdown, restart and the
stale-epoch `error`. Six rules are checked:

| Rule | In plain words |
|---|---|
| `OneActiveLease` | The control plane never holds two active leases for one run. |
| `StaleWritesRejected` | A worker's message is only ever applied to the lease it was sent under. |
| `CompletedRunNotRerun` | Once the control plane has taken a run's completion, the run is never queued or leased again. |
| `PlatformNeverEndsARun` | A run is never stalled or cancelled by anything but the user, and never failed unless its harness failed. |
| `NoWorkLost` | A turn that ends, rather than dying with its process, has pushed its work to the branch. |
| `HeldLeaseIsRunning` | A live lease on a connected worker is one that worker process is running, about to receive, or has just completed. |

## Past bugs put back

The bugs come from git history. Each fix is still in today's code. The
mutations run on the model with the proposed fixes for the findings below,
so each broken rule is broken by the mutation alone.

| Bug | Mutation | Result | Trace |
|---|---|---|---|
| **64c55b9f**: a dropped worker socket expired its leases and stalled their runs, although the worker was still running them | `M1_disconnect_expires` | **caught**: `PlatformNeverEndsARun`, 3 steps | [M1](../../verification/leases/traces/M1_disconnect_expires.txt) |
| **6d7de538**: on hello, a worker adopted every active lease of its runtime: a restarted process took leases it was not running, and so did a worker that had finished a run while disconnected | `M2_adopt_any` | **caught**: `HeldLeaseIsRunning`, 4 steps | [M2](../../verification/leases/traces/M2_adopt_any.txt) |
| **b1e15ea2** (completion): taking a completion and ending the lease were two steps, so the lease could still expire after the completion was taken | `M3_complete_two_steps` | **caught**: `HeldLeaseIsRunning`, 5 steps; `CompletedRunNotRerun`, 7 steps | [M3](../../verification/leases/traces/M3_complete_two_steps.txt), [M3 rerun](../../verification/leases/traces/M3_complete_two_steps-rerun.txt) |
| **7b6b7085**: on shutdown, the worker sent `complete(cancelled)`, so the run ended instead of resuming, and a forge turn's unfinished work was dropped | `M4_shutdown_cancels` | **caught**: `NoWorkLost`, 4 steps | [M4](../../verification/leases/traces/M4_shutdown_cancels.txt) |
| **b1e15ea2** (expiry): an old lease row lapsing interrupted the run although a newer lease of the run was active | `M3b_expire_no_held_guard` | **missed**: every rule holds | none |
| Sanity check, not a past bug: the fence does not compare the epoch | `S_fence_ignores_epoch` | caught: `StaleWritesRejected`, 9 steps | [S](../../verification/leases/traces/S_fence_ignores_epoch.txt) |

The traces, told in the code's words:

- **M1:** a lease is granted to w1, and w1's socket drops. The hub expires
  the lease and stalls the run while w1 is still running it.
- **M2:** a lease is granted to w1, and the control plane restarts before w1
  receives it. w1 says hello listing no runs, and `adopt` renews the lease
  anyway. The run is now held by a worker that is not running it, until the
  TTL runs out.
- **M3:** w1 finishes and sends `complete`, and the hub takes it. The lease
  is still active, and nobody renews it. After 60 s, `expire` interrupts the
  run and queues it again, although it already completed.
- **M4:** w2 is running a turn and shuts down. The turn sends
  `complete(cancelled)` without pushing its work.
- **Why M3b is missed:** the guard only matters when a run has two active
  lease rows. With today's grant, that state cannot be reached: a run is
  granted only from `queued`/`recovering`, and `interrupt_lease` expires
  every active lease before it requeues the run. `OneActiveLease` holds in
  every state. The guard was needed when the TypeScript and Rust hubs ran
  side by side with tables of their own, and one process is not that. The
  model cannot see a defensive guard against a state its own design rules
  out. This is a real limit, not a modelling slip.

## Findings in today's code

All three are reported, not fixed: this ticket does not change lease
behaviour. Each would be a ticket of its own.

### 1. A control-plane restart during a completion runs the finished run again

Check `finding-rerun-after-restart` breaks `CompletedRunNotRerun` in 6
steps ([trace](../../verification/leases/traces/finding-rerun-after-restart.txt)):

1. The run is granted to w1, w1 runs the turn, pushes, and sends `complete`.
2. `worker_hub::run_message` takes it: `fence_lease_ending` marks the lease
   `completed`, and `complete_run` starts in a task of its own.
   `run_completion::complete_run` writes `summary` and `finished_at`, then
   runs the capture step (the project's screenshot command on the worker),
   which can take minutes. The run's status is still `running`, because it
   only changes when `run.completed` is appended at the end.
3. The control plane restarts in that window (a deploy or an update).
   `lease_fence::recover` finds a `running` run with no active lease and
   calls `interrupt_lease`. The run becomes `recovering`, `finished_at` is
   cleared, and the run is queued to run again.

Harm: a run that finished runs a second time, and its `run.completed`, pull
request and chat delivery never happen. **Reproduced** on the real code
with a scratch test on the embedded test database: `fence_lease_ending`,
then the `finished_at` write, then `recover`. The result was status
`recovering`, `finished_at` null, and one `run.interrupted`
([replay](../../verification/leases/traces/replay-rerun-after-restart.txt)).
The TypeScript reconcile guarded this case (`finished_at is not null`, in
754b4a9a), and the guard was not carried into the Rust `recover`. Proposed
fix, as modelled by `FixRecoverFinished`: `recover` finishes a run whose
completion was taken instead of requeuing it.

### 2. A stale-epoch error for an old turn cancels the new turn of the same run

Check `finding-stale-cancels-new-turn` breaks `PlatformNeverEndsARun` in 14
steps ([trace](../../verification/leases/traces/finding-stale-cancels-new-turn.txt)):

1. w2 runs the turn of lease 1. Its socket stays down for over 60 s (the
   trace uses a control-plane restart, and a network outage gives the same
   path). Lease 1 lapses.
2. w2 reconnects. `adopt` interrupts the lapsed lease, and dispatch grants
   the run again, as lease 2, to w2: its slot counts only active leases, and
   lease 1 is expired.
3. The turn of lease 1 is still running. Its next heartbeat is fenced as
   stale, and the hub sends `stale lease epoch for run R`.
4. Meanwhile `handle_lease` for lease 2 has filed the new turn under the
   same run id in `shared.active`, replacing lease 1's entry. The `error`
   handler cancels `shared.active[R]`, which is lease 2's turn.
5. Lease 2's turn pushes and sends `complete(cancelled)`, which is current
   and is taken. The run ends **cancelled**, and nobody cancelled it. Lease
   1's turn is never told to stop. Until it ends, two harnesses work in the
   same checkout.

**Reproduced** on the worker: a scratch test files two turns under one run
the way `handle_lease` does, then passes the stale-epoch error to
`control::handle_message`. The new turn was cancelled and the old one was
not ([replay](../../verification/leases/traces/replay-stale-cancels-new-turn.txt)).
Steps 1 and 2 follow from reading `adopt`, `dispatch` and
`claim_candidate`, and were not replayed. Proposed fix, as modelled by
`FixKeyByLease`: the worker files turns by lease (run and epoch), and the
stale error names the epoch.

### 3. Adoption matches by run id, so it can renew a lease the worker is not running

Check `finding-adopt-by-run-id` breaks `HeldLeaseIsRunning` in 9 steps
([trace](../../verification/leases/traces/finding-adopt-by-run-id.txt)):
the old turn of lease 1 is still running on w1 when the run is granted again
to w1 as lease 2. w1's socket drops before lease 2 arrives. On reconnect,
`activeRuns` lists the run id because of the old turn, so `adopt` renews
lease 2, which w1 will never run. The run waits for the 60 s TTL, then is
interrupted, and the interruption counts toward `MAX_RUN_RECOVERIES`. The
harm is small: a delay and a used recovery. The cause is the same as #2, and
so is the fix (`activeRuns` lists leases). This one was not replayed on the
code; it follows from `lease_fence::adopt` comparing
`active_runs.contains(&run.identity.id)`.

With both fixes switched on, the `fixed` check passes every rule over
25,036,528 states.

## What the model does not cover

Bounds: 1 run, 2 workers, `MaxRecoveries = 2` (the code has 3), one restart
per worker, one control-plane restart, one dropped socket per worker. Time is
abstract: a lease lapses only while nobody renews it, so a control plane too
stalled to read heartbeats is not modelled. `interrupt_lease` and boot
`recover` are single steps, although each is several statements. Left out:
user cancel and steering (and with it the #856 double run, 00381ff1),
other chat surfaces, git contents, `unpushedHead` and push refusals
(434bbbf8, f3ba28d6), checkout leases and `/api/git` tokens, credentials,
and liveness. The three bugs fixed in the TypeScript API are put back into
today's Rust design, and how faithful that re-expression is remains a
judgement.

## Is it faithful enough to trust?

Yes, within its scope, for these reasons:

- Every action points to code a reviewer can open (README, coverage table),
  and it was written by reading that code.
- It catches four of five past bugs with short, readable traces. The miss is
  explained by the model's design, not by a vacuous rule.
- Its three findings come from today's code. Two were reproduced by running
  the real functions, and no trace needed a step the code cannot take.
- One modelling error turned up during the pilot and was fixed. An early
  version let a lease lapse while its message was still in flight to the
  worker (milliseconds against a 60 s TTL). That produced a misleading trace.
  `Lapse` now rules it out, and the README records the assumption.

It is not a proof about the code. Its passes hold only inside the bounds and
the abstraction. Nothing ties it to the code after the sync commit
(`573587e7`): the next change to `lease_fence.rs` or `control.rs` can make it
stale without anyone noticing.

## Should a plugin be built?

**Not yet.** The research doc's success test had two halves:

1. *Find or rule out a real design bug, or catch every mutation.* **Met.** It
   found two real bugs and one minor one, and caught 4 of 5 mutations.
2. *Stay in step across a few merged pull requests at under about an hour of
   upkeep each.* **Not measured.** Nothing covered has merged since the sync
   commit.

What the pilot showed about building a plugin:

- **The value is in the findings, not the tooling.** The two bugs came from
  modelling both sides of the protocol together. A plugin automates running
  TLC and filing tickets, but the expensive, judgement-heavy part is writing
  the model and replaying traces on the code (most of this pilot's time).
- **A runtime would have helped in two places.** Toolchain setup (Java and
  TLC, about 5 minutes by hand) and holding traces to code: the first long
  run printed 2 GB of traces until `-continue` was dropped. Both are small
  and can live in the verify skill and `check.sh`.
- **The real risk is drift, which is what a plugin's re-check node would
  address.** Its value depends on how often covered code changes and how
  long each update takes, and the second half of the test measures exactly
  that.

Recommendation:

1. File the two reproduced findings (and #3 with #2) as bug tickets. Fixing
   them is the payoff of this pilot.
2. On the next two or three merged pull requests that touch the covered
   files (the fixes above will be the first), follow
   `skills/verify-worker-lease` by hand and record the upkeep time each
   took. Fixing finding 1 or 2 means changing the model in the same way as
   `FixRecoverFinished` or `FixKeyByLease`, which is a good first test of
   upkeep.
3. Ticket the plugin (re-check on `pr.merged`, a non-blocking stage, the
   toolchain installer) only if that upkeep stays under about an hour. If
   it does not, keep the model as a hand-run skill and stop there.
