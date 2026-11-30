# How repository state reaches Autopilot

Investigation for kadima-tech/autopilot#742: why the project manager's picture
of the repository (branches, pull requests, merges, CI, ticket states) drifts
from the real one, and what changed so it cannot be missed.

## Sources

Everything Autopilot knows about a forge is **pulled**. All of it runs in the
TypeScript API (`apps/api`), started from `apps/api/src/server.ts`.

| What | Who reads it | When | Where it lands |
| --- | --- | --- | --- |
| A workstream's linked change request (state, merged, draft, mergeability, head/base SHA) | `ChangeRequestSync` (`domain/change-sync.ts`) | Every 30s (`AUTOPILOT_CHANGE_SYNC_MS`), for every linked workstream that is not archived or `done`; once at start | `change.observed` event → `workstreams.pr_status`; a merged reading calls `reconcileMergedChange`, which marks the workstream `done` |
| A workstream's branch CI | `CiWatch` (`domain/ci-observation.ts`) through `RepositoryCi.summaries` | Every 60s; the summary is cached 60s | `ci.observed` event → `workstreams.ci_status` |
| Default-branch CI of watched repositories | CI responder plugin (`plugins/ci-responder`) | Signed webhook `POST /api/hooks/ci`, plus a backup poll | `ci.status_changed` workflow delivery (not the PM context) |
| Tracker tickets (Linear, GitHub Issues) | tracker drivers through `syncAllIntegrations` | Every 15s (`AUTOPILOT_TRACKER_SYNC_MS`) | `project_tasks`; `project_integrations.last_synced_at` |
| Pushes made by a run | the worker, through run events | As the run reports them | `git.commit`, `workstream.state.baselined` → `head_sha` |

There is no webhook for pull requests or branch pushes, and no event bus from
the forge. The only webhook is the CI responder's, for default-branch failures.

The PM reads none of these tables directly. Each turn gets a brief
(`turnBrief`, `domain/planning-brief.ts`) built from `PlanningService.context`,
and `autopilot planning context` returns the full context.

## Causes of drift

1. **The PM never saw forge state.** `pmWorkstream` (`domain/planning-workstreams.ts`)
   gave the PM a workstream's id, title, status, attentions and latest run,
   with no branch, pull request or CI. Everything the PM said about the
   repository was inferred from the workstream status, and the status lags
   the forge:
   - a pull request **closed without merging** leaves the workstream
     `ready_to_merge` (the projector only moves to `done` on integration);
   - a pull request **merged while a run is still active**, or before the
     base ref advanced, is refused by `reconcileMergedChange` and retried. Until
     then the status still reads as open work, although `pr_status` already
     says merged;
   - a push made by hand changes the pull request's head (stored in
     `pr_status.headSha`), which the PM could not see.
2. **A failed read was silent.** When the forge refused (rate limit, expired
   credential, outage), `ChangeRequestSync` logged a console warning and kept
   the last stored reading. A failed CI read was dropped on purpose so it would
   not wipe the last known CI. In both cases the stale value looked current.
3. **Nothing recorded when a reading was confirmed.** Readings are appended
   only when they change (`sameChangeRequest`, `sameReading`), so the event log
   says when the state last *changed*, never when it was last *checked*.
   `ci_status.verifiedAt` is the time of the last change. Freshness could not
   be seen anywhere.
4. **CI was polled only for workstreams in review.** `CiWatch` read
   `ready_for_review` / `ready_to_merge` only, so CI for a push on a running or
   `needs_action` workstream (for example one blocked *because* CI failed) was
   read only when a client opened its CI tab.
5. **Workstreams past the 50th were never polled for CI.** `RepositoryCi.summaries`
   reads at most `SUMMARY_LIMIT` (50) ids and drops the rest, so with more
   open workstreams than that, the oldest were never read.

A dropped or delayed event was never the problem as such: there are no
forge events to drop. Polling re-reads full state on every pass, so a missed
pass is recovered by the next one. The gaps above made the state invisible to
the PM, or made a stale value look current.

## What changed

- `repository_readings` (`domain/repository-freshness.ts`) records each read
  per workstream and kind (`change_request`, `ci`): `attempted_at`,
  `checked_at` (the last time the forge answered) and `error`. It is
  bookkeeping, not a projection: the readings themselves stay events.
  `ChangeRequestSync.read` and `ciObserver` record every attempt, failed ones
  included. A failure keeps `checked_at`, so its age shows how long the state
  has gone unconfirmed. A reading older than five minutes
  (`REPOSITORY_STALE_AFTER_MS`, several missed passes) is `stale`.
- `CiWatch` reads every open workstream with a branch (not `done`,
  `cancelled` or `backlog`), in batches of `SUMMARY_LIMIT`, so none is left
  out. A CI read that throws is recorded as a failed attempt too.
- The PM context gives every workstream a `repository` block: branch, base,
  the change request as the forge last reported it, CI, and `freshness` per
  kind. The context and the turn brief carry `repositorySync`: the oldest
  confirmation among open workstreams, which readings are stale or failing
  and why, and when each tracker connection last synced. The brief's hint
  tells the PM that the status can lag the forge, and that it must give the
  age of information that is stale instead of presenting it as current.

What the PM may do is unchanged: no action, tool or grant was added or
removed.

## Seeing how fresh it is

- Ask the PM, or run `autopilot planning context`: `repositorySync` and each
  workstream's `repository.freshness`.
- One workstream: `autopilot planning context --input '{"workstreamId":"…"}'`.
