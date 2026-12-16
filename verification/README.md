# Formal models

A repository registers its formal (TLA+) models in
[`models.json`](models.json). The `autopilot.formal-verification` plugin
([`plugins/formal-verification`](../plugins/formal-verification/plugin.json))
keeps them honest after each engineering run. It only warns: nothing here is
a CI gate and no result blocks a ticket or a merge. A project with no
`models.json` costs nothing.

## Register a model

Add an entry to `models.json` (version 1):

| Field | Meaning |
|---|---|
| `id`, `title` | Lowercase id (letters, digits, dashes) and a name. |
| `kind` | `tla+` (the default). |
| `covers` | Globs of the code the model describes. A change to one triggers the check. |
| `files` | Globs of the model's own files (spec, check script, README). Editing them counts as updating the model. |
| `check` | Command run from the repository root. For TLA+ it prints `ok`/`DRIFT`/`ERROR` lines, one per check, and `summary:`; see `leases/check.sh`. |
| `setup` | What the check needs installed, in words. |
| `assumptions` | The file that states what the model assumes; re-checked against every change to the covered paths. |
| `pin` | The commit the model was last confirmed against. Move it, in the same change as the code, when you confirm the model still matches. |

| Model | What it checks |
|---|---|
| [`leases/`](leases/README.md) | A run's lease between the control plane and its workers. |
| [`approvals/`](approvals/README.md) | Engineering approvals: one answer per approval, a cancelled or denied run never runs, auto-merge waits only on approvals someone can answer. |
| [`ticket-start/`](ticket-start/README.md) | Product to engineering: a ticket start, its discovery turn and a cancel. |
| [`design-handoff/`](design-handoff/README.md) | Design to engineering: a design review's approval and handoff against a stage run and a cancel. |
| [`continuation/`](continuation/README.md) | Engineering follow-ups: messages to a workstream start one run at a time, each message once. |
| [`delivery/`](delivery/README.md) | Engineering to product: from a run's end to its pull request merged and its ticket Done. |

Each model directory holds the spec, a `checks` file and a `check.sh` that
hands both to [`tlc-check.sh`](tlc-check.sh), which writes TLC's
configuration, runs it and prints the lines below. Its header describes the
`checks` format.

## What a run reports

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
