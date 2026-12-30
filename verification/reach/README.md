# Reach model (TLA+)

A TLC-checked model of a run that uses another computer without moving there
(`ap device exec`, `shell`, `cp`, `forward`, and `adb` to a phone on another
computer): what a run starts elsewhere ends when its lease does, also when that
computer is cut off or its worker dies, and an old turn never works next to a
new one on the same computer. CI runs every check below on each pull request
(`Formal models`, [`../README.md`](../README.md)).

```sh
verification/reach/check.sh                  # every check
verification/reach/check.sh old_links_stay   # one check
verification/reach/check.sh --list           # the checks and what each must give
```

A **link** is a connection between two computers that the server relays. It is
a lease holder like a worker process, so the model extends
[`LeaseHolder.tla`](../LeaseHolder.tla): a link belongs to the process that
took it and never carries on in another one.

## Where it is in the code

| Model action | Code |
|---|---|
| `Open` | `apps/server/src/domain/reach.rs` `open`, for a live lease only; `apps/worker/src/reach.rs` `open` first ends the run's links of other leases (`end_older`) and waits until their work is gone |
| `Start`, `Finish` | `apps/worker/src/reach.rs` `exec` |
| `Cut` | `domain/reach.rs` `settle`, every 2 seconds while there are links; `crates/reach/src/wire.rs` ends a link when an end is silent for 30 seconds |
| `SeeEnd` | `wire.rs` `read` hears the close; `apps/worker/src/reach.rs` `serve` drops the work, and `guarded.rs` kills each command's process group |
| `Silence` | the same 30 seconds, measured on the far computer |
| `CutOff`, `ComesBack` | the network |
| `Dies` | `guarded.rs`: a small process in each command's group waits on a pipe the worker holds, and kills the group when the worker is gone. A terminal hangs up by itself |
| `Restarts` | links are kept in memory only and their tokens work once, so a new process has none |
| `LeaseEnds`, `NextLease` | the lease table, in more detail in [`../leases`](../leases/README.md) |

A phone on another computer is held as in [`../attached`](../attached/README.md):
its own computer opens, closes and cleans the access. The link is only the way
to it.

## The checks

Results with TLC `2026.12.16` (the pinned jar), on a busy laptop with 14 cores:

| Check | What is broken | Result |
|---|---|---|
| `safety` | nothing: three leases, four links, three faults | pass: 3,885,600 states, 15 s |
| `liveness` | nothing: two leases, three links, two faults | pass: 38,208 states, 2 s |
| `reaches_second_turn` | nothing: a second turn that works on the same computer must be reachable | breaks `NeverASecondTurn` in 5 steps |
| `link_outlives_lease` | the server leaves a link open when its lease ends | breaks `ReachEndsWithItsLease` in 7 steps |
| `no_silence_limit` | a computer that is cut off keeps its commands running | breaks `ReachEndsWithItsLease` in 11 steps |
| `old_links_stay` | a computer takes a link of a new lease before it ended the old one's | breaks `OneTurnPerComputer` in 7 steps |
| `link_resumes` | a restarted worker carries on with its previous process's links | breaks `LinksAreNotResumed` in 4 steps |
| `orphans_stay` | a worker that dies leaves its commands running | breaks `NothingRunsAlone` in 4 steps |
| `ended_lease_links` | the server opens a link for a lease that ended | breaks `OpensForALiveLease` in 3 steps |

## The rules

| Rule | In plain words |
|---|---|
| `OneTurnPerComputer` | On one computer, a run's old turn never works next to its new one. |
| `NothingRunsAlone` | Everything a run started there has a link whose end ends it. |
| `LinksAreNotResumed` | Only the worker process that took a link serves it (`AdoptsOnlyItsOwnLease`). |
| `OpensForALiveLease` | A link is opened only for a lease that is live. |
| `ReachEndsWithItsLease` | Once a lease is over, what it started elsewhere ends, wherever that is. |

## What it leaves out

- **Time.** The model says that stale work ends, not how soon: at most 30
  seconds on a computer that is cut off, and about 2 otherwise. A test keeps
  the 30 seconds below the time a lost worker's lease lives.
- **Two computers at once.** For up to 30 seconds a command can still run on a
  computer that is cut off while the run's next turn works on *another* one.
- **What leaves its process group.** A program that starts a daemon in its own
  session (`docker compose up -d`, a Gradle daemon) leaves it running, as it
  would at home. A guard that is killed on its own no longer watches.
- **What a command did**: files copied to another computer stay there.

## Pin

At `9f5b26b5`, the part of `apps/worker/src/reach.rs` that runs a command, copies
files and joins a port became `answer_here`, which the agent in a Firecracker machine
also uses. A link between computers still goes through `open`, `serve` and `end_older`
as before, so no step here changed.
