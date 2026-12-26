# Formal models

A repository registers its formal (TLA+) models in
[`models.json`](models.json). Two things keep them honest:

- **CI** ([`.github/workflows/formal.yml`](../.github/workflows/formal.yml),
  the `Formal models` check) runs every registered model on every pull request
  and on main: each exhaustive check must pass and each broken variant must
  break the rule it names. A model that no longer catches its mutations fails
  the build like a broken one does.
- The `autopilot.formal-verification` plugin
  ([`plugins/formal-verification`](../plugins/formal-verification/plugin.json))
  runs after each engineering run and warns when covered code changed without
  the model (`stale`). That is a warning, not a gate: TLC cannot see the code,
  so only a person or an agent can say the model still describes it.

| Model | What it is |
|---|---|
| [`leases/`](leases/README.md) | Worker leasing as the code does it today: grant, fence, expiry, adopt, recover, interruption. |
| [`runs/`](runs/README.md) | One run's lifecycle in the target design: approval, lease, push, PR, VMs, recovery. |
| [`routing/`](routing/README.md) | Which computer a waiting job gets, as the code does it, on the user's own computers and on ones made on demand. |
| [`switch/`](switch/README.md) | A run moving to another computer while it works, as the code does it, on the user's own computers and on ones made on demand. |
| [`attached/`](attached/README.md) | Phones, emulators and simulators that runs take turns with, and the limit on how many are made. |
| [`reach/`](reach/README.md) | What a run does on another computer without moving there ends with its lease. |
| [`delegation/`](delegation/README.md) | Work handed to an agent ends in one report for whoever handed it over, also when a review agent judges it first, as the code does it. Updates on the way end nothing, and an agent that takes no input while it works still reads every message before its answer counts. |
| [`LeaseHolder.tla`](LeaseHolder.tla) | The reconnect rule every kind of lease holder keeps (below). |

## Run them locally

You need Java 11 or later (any JRE; CI uses Temurin 21) and the pinned
`tla2tools.jar`:

```sh
export AUTOPILOT_TOOLCHAIN_HOME=~/.autopilot-toolchain   # anywhere outside the checkout
verification/install-tools.sh                           # downloads and checks the pinned jar
pnpm formal                                             # every model, every check
pnpm formal run-lifecycle                               # one model, by id
verification/leases/check.sh fixed M2_adopt_any         # some checks of one model
verification/runs/check.sh --list                       # a model's checks and what each must give
```

`JAVA` names the java binary (default: `java` on the path) and `TLA2TOOLS`
the jar, if it is not in `$AUTOPILOT_TOOLCHAIN_HOME/tla`. Each line of output
starts with `ok`, `DRIFT` (the check gave something else than it must) or
`ERROR` (TLC did not finish); TLC's full output and counterexample are in
`<model>/out/<check>.out`. The exhaustive lease check (`fixed`) explores tens
of millions of states: minutes on a laptop, longer on a CI runner.

A check that must pass uses every core. A broken variant runs on one TLC
worker, so it stops at the first broken rule in breadth-first order every
time; with several, a later break of another rule can be reported first and
the check drifts by chance.

## How CI runs them

`node verification/models.mjs matrix` splits each model into jobs: one per
exhaustive check (`pass`) and one for all its broken variants, so the wall
time is the slowest exhaustive check. TLC's answer depends only on
`verification/` and the pinned jar, so a job that passed is remembered under
the hash of those files and the workflow: a pull request that changes neither
gets the remembered result in seconds, and any change to a model, a check,
[`tlc.sh`](tlc.sh) or the pin runs TLC again. Running the workflow by hand
(`workflow_dispatch`) ignores what was remembered.

On a failure, the job uploads `verification/*/out/*.out` as the
`tlc-output-*` artifact: the counterexample is there.

Making it required is a branch protection setting on `main`: require the
status check **`Formal models`** (the job that waits for all the others; the
per-check jobs' names change with the models, so do not require those).

## Rules every lease holder keeps

A worker process holds leases today; a device session and a VM will. Whatever
holds a lease must, when it comes back (a reconnect, a restart, a resumed
session), keep the lease only if it is the same incarnation the lease was
granted to, the check `lease_fence::adopt` makes on a worker's hello. A
restarted process never carries on under its previous process's lease; that
lease is interrupted. The run lifecycle model's first draft let a restarted
worker reconnect while its old process's lease was still live, and TLC broke
`LiveLeaseIsHeld` in four steps (grant, crash, restart, reconnect).

[`LeaseHolder.tla`](LeaseHolder.tla) states the rule once, as
`AdoptsOnlyItsOwnLease`. A model with lease holders:

1. `EXTENDS LeaseHolder` and checks, as an invariant, the rule over its live
   leases (`ReconnectKeepsOnlyOwnLease` in the models here);
2. records on each lease the incarnation it was granted to, and gives the
   holder a new incarnation on every restart;
3. has a broken variant that keeps any lease on reconnect and must break the
   rule (`M2_adopt_any-restart` in `leases/`, `adopt_any` in `runs/` and
   `switch/`).

A new holder kind in the code is added to a model this way before its code
merges.

## Register a model

Put it in its own directory with a `check.sh` that sources
[`tlc.sh`](tlc.sh) (see [`runs/check.sh`](runs/check.sh)), a README that states
its rules, coverage and assumptions, and `out/` in its `.gitignore`. Every
rule needs at least one broken variant that breaks it. Then add an entry to
`models.json` (version 1); CI picks it up from there.

| Field | Meaning |
|---|---|
| `id`, `title` | Lowercase id (letters, digits, dashes) and a name. |
| `kind` | `tla+` (the default). |
| `covers` | Globs of the code the model describes. A change to one triggers the plugin's check. |
| `files` | Globs of the model's own files (spec, check script, README, the shared `tlc.sh` and `LeaseHolder.tla`). Editing them counts as updating the model. |
| `check` | Command run from the repository root. It prints `ok`/`DRIFT`/`ERROR` lines, one per check, and `summary:`, and lists its checks with `--list`; `tlc.sh` does all three. |
| `setup` | What the check needs installed, in words. |
| `assumptions` | The file that states what the model assumes; re-checked against every change to the covered paths. |
| `pin` | The commit the model was last confirmed against. Move it, in the same change as the code, when you confirm the model still matches. |

## What the plugin reports

Add the project workflow node `autopilot.formal-verification/after-run`
(Engineering's `pr.opened` and `pr.updated` link to it). After a change
request opens or updates, it runs the check of each model whose covered code
or files the change touches and reports, per model:

- **pass**: the check ran and every line gave what it must.
- **warn**: the check failed, could not run, or a mutation stopped producing
  its trace (`DRIFT`): the model and the code have parted. Broken or unclear
  assumptions are named.
- **stale**: covered code changed while neither the model's files nor its pin
  did. Say the change does not affect the model with
  `autopilot.formal-verification.dismiss` and a reason; a later change that
  touches the model's code is flagged again.

Ask the Project Lead for the latest checks, the candidate shortlist and the
upkeep per model (`autopilot.formal-verification.list`).

## Upkeep

When a change edits a model's files or moves its pin, the node records the
minutes it took to keep the model in step. `list` shows the total, mean and
longest per model and flags a model whose mean is over 60 minutes per pull
request.

## Candidates

The same node screens the change for protocol-shaped code (leases, locks,
epochs, retries, idempotency keys, state machines, queues, recovery), checks
bug history and existing coverage, and proposes a ranked shortlist: paths,
rule at risk, evidence and rough cost. The Project Lead asks you about a
candidate and builds nothing until you say yes; a yes gives a ticket brief.

A one-off scan of the existing codebase is the separate
`autopilot.formal-verification/scanner` node, started by
`autopilot.formal-verification.scan` when you ask for one. It is not part of
the automatic step.

## Before a run

When a ticket changes a modelled protocol (new states, messages or fields,
fence, adoption or recovery changes), update the model first and get its check
passing, then change the code. The Project Lead says so in the ticket brief.
