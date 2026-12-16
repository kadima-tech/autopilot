# Worker lease model (TLA+)

A TLC-checked model of one workstream run's lease, between the control
plane's `leases` table and the workers that run it. It is a hand-run pilot:
nothing in CI runs it, and a failing or stale check blocks no ticket and no
merge. What it found and whether to build on it:
[`docs/research/worker-lease-tla-pilot.md`](../../docs/research/worker-lease-tla-pilot.md).
How an agent rechecks it after a change: [`skills/verify-worker-lease`](../../skills/verify-worker-lease/SKILL.md).

## Run it by hand

You need Java 11 or later and `tla2tools.jar`. The pilot used a Temurin 21 JRE
and the jar from the TLA+ `v1.8.0` release, which reports itself as
`TLC2 Version 2026.12.06.053005 (rev: ee917f6)` (sha256
`28db9aefb82351b746c3d87cfab58a9c82ae704ebcc9ee7544b79e68462d6f1b`). Install
both outside the checkout, for example in `$AUTOPILOT_TOOLCHAIN_HOME`:

```sh
cd "$AUTOPILOT_TOOLCHAIN_HOME" && mkdir -p tla jdk
curl -fsSL -o tla/tla2tools.jar https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar
curl -fsSL https://api.adoptium.net/v3/binary/latest/21/ga/mac/aarch64/jre/hotspot/normal/eclipse | tar xz -C jdk
```

Then, from the repository root:

```sh
JAVA=$AUTOPILOT_TOOLCHAIN_HOME/jdk/jdk-21*/Contents/Home/bin/java \
TLA2TOOLS=$AUTOPILOT_TOOLCHAIN_HOME/tla/tla2tools.jar \
verification/leases/check.sh            # every check, about 2.5 minutes on 16 cores
verification/leases/check.sh fixed      # one check
```

The checks are listed in [`checks`](checks), which
[`../tlc-check.sh`](../tlc-check.sh) runs. Each line says whether the check
passed or which rule broke, and in how many steps. TLC's full output, with the counterexample, is in
`verification/leases/out/<check>.out` (git-ignored). TLC searches breadth
first and stops at the first broken rule, so the trace is a shortest one.
The traces from the pilot run are in [`traces/`](traces).

## The checks

The model has two switches for the fixes of the findings
(`FixKeyByLease`, made in #931 and so on in today's code; `FixRecoverFinished`, proposed) and one for a past bug put back
(`Mutation`). The past bugs run on the *fixed* model, so the rule a mutation
breaks is broken by that mutation alone.

| Check | What it is | Pilot result |
|---|---|---|
| `fixed` | Today's code (both fixes made) | pass: 25,036,528 states, 47 steps deep, 65 s |
| `as-is` | The code before #931 and #930 | breaks `CompletedRunNotRerun` in 6 steps |
| `finding-rerun-after-restart` | `recover` before #930, fixed worker | breaks `CompletedRunNotRerun` in 6 steps |
| `finding-stale-cancels-new-turn` | The worker before #931 (turns keyed by run), fixed `recover` | breaks `PlatformNeverEndsARun` in 14 steps |
| `finding-adopt-by-run-id` | The worker before #931 (hello lists run ids), fixed `recover` | breaks `HeldLeaseIsRunning` in 9 steps |
| `M1_disconnect_expires` | 64c55b9f put back | breaks `PlatformNeverEndsARun` in 3 steps |
| `M2_adopt_any` | 6d7de538 put back | breaks `HeldLeaseIsRunning` in 4 steps |
| `M3_complete_two_steps` | b1e15ea2 (completion) put back | breaks `HeldLeaseIsRunning` in 5 steps |
| `M3_complete_two_steps-rerun` | the same, `CompletedRunNotRerun` only | breaks it in 7 steps |
| `M3b_expire_no_held_guard` | b1e15ea2 (expiry guard) put back | pass: **not caught** |
| `M4_shutdown_cancels` | 7b6b7085 put back | breaks `NoWorkLost` in 4 steps |
| `S_fence_ignores_epoch` | sanity: the fence ignores the epoch | breaks `StaleWritesRejected` in 9 steps |

## The rules

| Rule | In plain words |
|---|---|
| `OneActiveLease` | The control plane never holds two active leases for one run. |
| `StaleWritesRejected` | A worker's message is only ever applied to the lease it was sent under. |
| `CompletedRunNotRerun` | Once the control plane has taken a run's completion, the run is never queued or leased again. |
| `PlatformNeverEndsARun` | A run is never stalled or cancelled by anything but the user, and never failed unless its harness failed. |
| `NoWorkLost` | A turn that ends, rather than dying with its process, has pushed its work to the branch. |
| `HeldLeaseIsRunning` | A live lease on a connected worker is one that worker process is running, about to receive, or has just completed. |

## What it covers

Coverage, last confirmed against the code at commit
**`e5388891d1062555a1aaf4a6aeb6c5aa07d517c2`** (#931, the worker keys its
turns by lease, merged with main):

| Model action | Code |
|---|---|
| `Grant` | `apps/server/src/domain/workstream_grant.rs` (`claim_candidate`, the `insert into leases` with `epoch = max + 1`), `dispatch.rs` (a slot counts active leases) |
| `ServerTakesMessage` | `apps/server/src/domain/worker_hub.rs` (`fenced`, `run_message`), `lease_fence.rs` (`fence_lease`, `fence_lease_ending`) |
| `FinishRun` | `worker_hub.rs` `complete_run` → `run_completion.rs` `complete_run` (its run row and end event, after the capture step) |
| `Lapse`, `Expire` | `lease_fence.rs` `expire` (with the `held` guard), `interrupt_lease` |
| `ServerRestart` | `worker_hub.rs` `recover_leases` → `lease_fence.rs` `recover`; a taken completion (stored on its lease by `fence_lease_ending`) is finished again, not requeued (`FixRecoverFinished`, #930) |
| `Connect` | `lease_fence.rs` `adopt` (incarnation, `activeLeases`, lapsed) |
| `Disconnect` | `worker_hub.rs` socket close (workstream leases left to the TTL); `lease.rs` `LeaseSink::send` dropping messages |
| `WorkerTakesLease` | `apps/worker/src/control.rs` `"lease"` → `handle_lease` (`shared.active.insert(lease_id, …)`) |
| `WorkerHearsStale` | `control.rs` `"error"` (the error carries the refused `leaseId`; only that lease's turn is cancelled) |
| `Heartbeat` | `apps/worker/src/lease.rs` heartbeat ticker in `run_lease_with` |
| `TurnEnds` | `lease.rs` `run_lease_with` (push, then `complete`), `control.rs` `handle_lease` (`active.remove(lease_id)`) |
| `Shutdown`, `Restart` | `lease.rs` (`shared.stopping`: push, no `complete`), `apps/worker/src/main.rs` shutdown, `state.rs` `incarnation` |

Bounds: 1 run, 2 workers, `MaxRecoveries = 2` (the code has 3), one restart
per worker, one control-plane restart, one dropped socket per worker, at most
3 messages in flight per direction. Every rule is checked over every order of
the steps within those bounds.

## Assumptions and what it leaves out

- **Atomic steps.** Each SQL statement is one step, and so are the few that
  run together with nothing in between that the model cares about:
  `interrupt_lease` (expire the leases, record the interruption, requeue or
  park) and `recover` at boot are single steps here.
- **Time.** There are no clocks. A lease "lapses" only while nobody renews it:
  its socket is down, its process restarted, or its turn is gone and no
  lease or `complete` for it is in flight. A lapse while the worker is
  connected and heartbeating every 5 s (TTL 60 s) is left out, so a stalled
  control plane or event loop is not modelled.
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
