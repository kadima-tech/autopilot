---
name: verify-worker-lease
description: "Check a change to workstream run leasing (the worker's lease.rs, completions.rs and control.rs, the server's lease_fence.rs, workstream_grant.rs, worker_hub.rs lease handling, run_completion.rs) against the TLA+ model in verification/leases. Use when a change touches who holds a run, epochs, heartbeats, expiry, adoption after a reconnect, restart recovery, interruption, or how a run's completion is taken. CI runs the model's checks; this skill is for keeping the model in step with the code."
---

# Verify the worker lease

`verification/leases/WorkerLease.tla` models one run's lease between the
control plane and the workers, and TLC checks its rules over every order of
steps within small bounds. Its README holds the rules in plain words, the
coverage table (model action to code) and the sync commit. Read it first.

CI (`Formal models`) runs every check on each pull request, so a model edit
that breaks one fails the build. CI cannot tell whether the model still
describes the code; that is what this skill is for.

## Does your change touch it?

It does if the diff from the sync commit in `verification/leases/README.md`
changes any code in its coverage table, or adds code that writes `leases`
rows, `runs.status` for a leased run, `shared.active` on the worker, or the
lease messages (`heartbeat`, `event`, `complete`, `complete.ok`, `lease`, the
stale-epoch `error`):

```sh
git diff <sync commit> -- apps/worker/src/lease.rs apps/worker/src/completions.rs apps/worker/src/control.rs apps/worker/src/main.rs \
  apps/worker/src/state.rs apps/server/src/domain/completions.rs \
  apps/server/src/domain/lease_fence.rs apps/server/src/domain/workstream_grant.rs apps/server/src/domain/worker_hub.rs \
  apps/server/src/domain/run_completion.rs apps/server/src/domain/run_checkpoint.rs apps/server/src/domain/dispatch.rs \
  apps/server/src/domain/made_devices.rs
```

Most of `lease.rs` (prompt, workspace, attachments, output file) is not
modelled; a change there needs no recheck. Changes to the order of push and
`complete`, the heartbeat, the shutdown path or `handle_lease` do.

## Run it

Install Java and the pinned `tla2tools.jar` (`verification/install-tools.sh`,
see `verification/README.md`), then:

```sh
verification/leases/check.sh
```

Every line must start with `ok`: the `fixed` check passes and every mutation
and finding still breaks its rule. The `finding-*` checks describe the code
before a fix (or today's code, before a proposed fix); see the README's
findings.

Read a broken rule with the pstack `/statechart` skill if it is available:
it tells each counterexample as its shortest path in plain words. Without
it, read `verification/leases/out/<check>.out` step by step against the
action names in the README's coverage table.

## A real bug or a modelling error?

Replay the trace against the real code, one step per action, before you
believe it. If a step cannot happen in the code, the model is wrong: fix the
model and say what was wrong. If every step can happen, it is a bug: tell it
as steps in the code's own words, with the harm in one sentence, and propose
a ticket. Do not weaken a rule or the model to make a check pass, and do not
change lease behaviour in the same change as the model.

A cheap replay is a scratch test that drives the real function: the worker's
`control::handle_message` with a `Shared` built as in `lease.rs`'s tests, or
the server's `lease_fence` functions on `support::Database` (see
`apps/server/tests/profiles.rs`). Keep it as evidence in
`verification/leases/traces/replay-*.txt`; do not commit the test.

## When the code changed on purpose

Update the model from the code, not from the result: keep one indivisible
step in the code as one action, and point every changed action at the code
in the README's coverage table. Change a rule only when the promise changed
on purpose, citing the evidence (doc comment, test, commit message). Rerun,
and if a check now passes, break the new code the way the rule guards
against and confirm the check catches it. When `fixed` passes and every
mutation still breaks its rule, move the sync commit in the README to the
commit you checked, and update the results table with the new numbers.

For drift that built up across several merges, use the pstack
`/maintain-formal-verification-skill`.
