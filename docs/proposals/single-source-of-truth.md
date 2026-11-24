# Workstream state: one source of truth

> **Status:** Phases 0–2 implemented on 2026-11-22, except step 2c, which was
> dropped (see Phase 2). The rebuild-from-log test landed on 2026-11-23. Not done from Phase 0: flagging GitHub connections
> made before the `workflow` scope was requested (the refused-push attention
> names the fix instead). Phases 3–5 implemented on 2026-11-24.
>
> **Trigger:** workstream `ws_bafadf79e2` ("App locks up when volume disappears
> for a moment"). The agent reported the work as committed and the pull request
> as on its way, while the push had been rejected twice and the UI showed
> "Unpushed commits on Sjaak's MacBook Pro".

## 1. What happened

1. The run's commit `b660349` adds one line to `.github/workflows/images.yml`.
2. GitHub refuses the push: `refusing to allow an OAuth App to create or update
   workflow … without workflow scope`. The OAuth connection only requests
   `repo` (`plugins/github/github-oauth-settings.ts:10`).
3. The worker reports every push failure that is neither an auth refusal nor a
   stale lease as "The forge credential needs push rights", and always adds
   "its next run there pushes them" (`apps/worker/src/workspace.rs:980-988`,
   `apps/worker/src/lease.rs:240-246`). The API does not recognise the refusal
   either (`apps/api/src/domain/git-errors.ts:7-11`).
4. "continue" starts a run pinned to the same computer, on top of the unpushed
   commit, which pushes it again and fails identically. Nothing stops the loop.
5. The agent's follow-up objective is only the user's text
   (`commands.ts:3151-3158`), its resumed session predates the push, and its
   prompt promises "The platform commits the work and opens the pull request
   when this run finishes" (`packages/contracts/src/prompt-parts.ts:118-125`).
   It cannot know the push failed.

The stored state was right; the agent was never shown it. But the investigation
found that the stored state itself is spread over several places that can drift.

## 2. Where workstream state lives today

```
GitHub (branch, PR, CI)          Worker checkout (git refs)
   │ PR polled every 30 s           │ reported once, at run end
   │ CI read on demand, 60 s cache  ▼
   ▼                     ┌──────────────── API (Postgres / PGlite) ───────────────┐
 pr_status (direct) ◄─── │ events ──refreshWorkstream (separate tx, no lock)──►   │
                         │   status, stats, pr_url, archived, attention_items     │
                         │ direct UPDATEs, not rebuildable from the log:          │
                         │   head_sha, pr_status, unpushed_*, branch_base_sha,    │
                         │   repo_ready, workspace_mode, runs.*, leases           │
                         │ process memory: lease fence, `interrupted` set         │
                         └──────┬──────────────────────────┬─────────────────────┘
                        snapshot + SSE              chat endpoint, CI poll
                                ▼                          ▼
           Native app: read-cache.json (no version, age hidden)
           derives sidebar groups, header state, "stopped" banner itself
           Agent: resumed session + fixed prompt promises
```

## 3. Why drift is possible

| # | Cause | Evidence |
|---|---|---|
| D1 | The log is the truth for some fields only; ~15 columns are written directly and a boot rebuild cannot restore them. | `commands.ts:6568` (`head_sha`), `change-sync.ts:198`, `commands.ts:6152`, `6201` (`pr_status`), `commands.ts:1083`, `1104` (`unpushed_*`), ~11 `update runs set status` sites |
| D2 | Append and projection are separate transactions; the projection reads the log outside its write transaction with no lock, so concurrent refreshes can store an older result. | `store.ts:178-193`, `projector.ts:431-446` |
| D3 | The same fact is stored twice: unpushed as columns (claim gate, provisioning) and as events (attention); run status in the `runs` table and in the projector's run map. | `chat/sources/workstream.ts:519`, `projector.ts:262-267`, `351-363`, `views.ts:192-264` |
| D4 | The same rule is computed in several places: sidebar groups, header state and the stopped banner in the client; three different "active" lists in the API; the supervisor checks a `failed` status the projector never produces. | `apps/native/shared/src/present/sidebar.rs:91-100`, `branch.rs:42-90`, `projects/fork.rs:26-32`, `views.ts:401` vs `planning.ts:204`, `supervisor.ts:93` |
| D5 | External facts are recorded as assertions: `git.commit` is emitted before the push, and the checkpoint's safe point becomes a local-only sha. | `apps/worker/kit/src/git.rs:478`, `run-checkpoint.ts:149` |
| D6 | The agent reads none of the stored state. | `commands.ts:3151`, `lease.rs:584-589`, `prompt-parts.ts:118-125` |
| D7 | The client replaces workstreams with no version check; an HTTP snapshot can overwrite newer SSE updates; the cache paints old data with no age. | `apps/native/.../host/data.rs:169`, `present/workstreams.rs:20-24`, `api.rs:1544` |
| D8 | Steering marks a run `cancelled` without an event and relies on a "boot reconciler" that does not exist; after a restart the workstream can stay "running" forever. | `commands.ts:3044-3056` |

## 4. Target design

- **One store.** The event log in Postgres is the only thing that is written.
  Every state change, including forge head, pull request status, unpushed
  commits, run and lease transitions, is an event.
- **Projections are caches of the log.** Workstream and run tables are written
  only by the projector, in the same transaction as the append, under a
  per-workstream lock, and carry a `version` (the last event `seq` folded in).
  Rebuilding from the log must reproduce them exactly.
- **External facts are observations.** Git on a worker and the forge are
  observed and recorded as dated events (`git.pushed`, `git.push.rejected`,
  `change.observed`), never assumed in advance.
- **One derivation.** Presentation state (group, header state, banner, needs
  action, active) is computed once, in `packages/contracts` with its Rust port
  held to fixtures as today, and shipped with each workstream view. Clients
  render it.
- **Caches are versioned.** The native app applies an update only if its
  version is newer, and `read-cache.json` stores the version and fetch time so
  stale data is labelled.
- **The agent reads the same state.** Each run starts with a platform-state
  brief generated from the projection.

## 5. Phases

Each phase ships on its own and leaves the system consistent.

### Phase 0 — Stop the push loop (small, urgent)

1. **Classify push rejections in the worker.** Distinguish credential refusal,
   stale lease, missing `workflow` scope, protected branch / hook / push rule,
   and other. Report `pushRejection: { kind, retryable, detail }` in the
   `complete` message. Only say "its next run there pushes them" when the
   rejection is retryable.
2. **Do not re-run a doomed push.** Record the rejection with the unpushed
   state. While the same commit is held for a non-retryable reason, a new run
   is not leased; the attention says what to change ("GitHub refused a change
   to `.github/workflows/`: reconnect GitHub with the `workflow` scope") with
   **Reconnect** and **Discard** actions. The block lifts when the forge
   credential changes.
3. **Request `repo workflow`.** Change the default scope, update
   `docs/deployment.md`, make `GitHubProvider.gitAuthFailure` name `workflow`
   when it is the missing scope, and flag stored connections whose
   `oauthScopes` lack it.
4. **Tell the agent the last outcome.** A follow-up run's objective gets the
   previous run's ending (push result, PR state, open attention items). The PR
   prompt becomes conditional: the platform *attempts* to push and open the
   PR, and the next run is told whether it did.
5. **Close the steering gap (D8).** At boot, before projections are rebuilt,
   every run the table records as ended but whose timeline has no ending
   event gets one (`reconcileEndedRuns`). Steering keeps leaving the event to
   the worker's completion, so a normal interrupt still shows one
   cancellation with the real reason.

Done when: replaying `ws_bafadf79e2`'s scenario in a test produces one push
attempt, a "reconnect with workflow scope" attention, no second run, and a
follow-up prompt that names the rejection.

### Phase 1 — Atomic projection (D2)

- `EventStore.append` takes a per-workstream lock (a transaction-scoped
  advisory lock on the workstream id, so it also holds before the row exists;
  PGlite already runs one transaction at a time), appends, folds and writes the
  projection in one transaction. `refreshWorkstream` takes the same lock.
- Add `workstreams.version`, the seq of the last event folded in; every
  `workstream` bus message carries it in `WorkstreamView.version`.
- Tests (`projection-atomic.test.ts`): concurrent appends on one workstream end
  with the projection equal to a fresh rebuild, on PGlite and, when
  `TEST_DATABASE_URL` is set, on Postgres; every published view has its own
  version.
- Until Phase 2, direct column writes (`change-sync`'s `pr_status`) publish a
  view without a new version, so Phase 4 clients must accept an equal version.

### Phase 2 — Everything through the log (D1, D3, D5)

Shipped in four steps:

- **2a (done): workstream columns.** `head_sha` (`git.pushed`), `pr_status`
  (`change.observed`, appended only when the status changed), `unpushed_*`
  (the existing `workstream.unpushed.held` / `.cleared`), `branch_base_sha`,
  `repo_ready` and `workspace_mode` (`workstream.workspace.chosen` /
  `.prepared` / `.failed`) are written only by the projector. The claim's
  compare-and-set uses `EventStore.appendIf`, which checks under the
  workstream lock. `repo_ready` is true unless the log has
  `workstream.created`, as the column default always meant. A one-off
  `workstream.state.baselined` event per workstream (marker
  `migration.workstream_state_baselined` in `app_settings`) records what was
  written directly before. `projection-guard.test.ts` fails if other code
  writes a projected column; conductor adoption's `status`/`stats` and the
  create insert's `repo_ready = false` are named exceptions.
  `forge.head.observed` was not needed: nothing reads a forge head other than
  the one the worker pushed.
- **2b (done): run status.** `runs.status` is written only by the projector,
  from the run map it already folded (open question 1, answered: the status
  is projected; the other run columns stay direct writes, made in the same
  transaction as the event through `EventStore.transact`). A continued pause
  stays `paused`; `run.interrupted` with `leaseKept` (a restart where the
  same worker may carry on) leaves the run leased; a steer or Stop records
  `run.stop.requested` (cancelled now, `run.cancelled` from the completion).
  `completeRun` no longer marks the run ended before the screenshot step, so
  the sidebar, the chat and the claim gate agree until `run.completed`.
  `run.status.baselined` covers runs whose stored status their events do not
  reproduce (none in production on 2026-11-22). The guard test covers
  `runs.status`.
- **2c (dropped): lease transitions as events.** The transitions already are
  events (`run.leased`, `run.resumed`, `run.interrupted`, the endings). What
  the `leases` row adds must not or cannot be in the log: the git endpoint
  token is a secret, the expiry is renewed by every heartbeat, and the row's
  status turns `completed` the moment the worker reports, before
  `run.completed` is written, which is what keeps a reconnecting worker from
  adopting a run whose screenshot step is still running. The row stays an
  operational record of the connection; who holds a run is read from the
  projected run status.
- **2d (done): checkpoint safe points.** `run_checkpoints.head_sha` is the
  newest commit known to have left the computer (the lease's starting head,
  or `git.pushed`); a mid-run `git.commit` goes to `local_head_sha`. A resume
  on the same worker continues from the local commit; anywhere else the safe
  point names the pushed one and says later commits may exist only on the
  first computer. `reconcileEndedRuns` also ends a run whose completion
  report arrived (`finished_at` set) but whose ending event was still waiting
  on the screenshot step when the API stopped.

- **Rebuild from the log (done, 2026-11-23).** `projection-rebuild.test.ts`
  seeds a forge workstream (a completed run, a paused and continued one, one
  interrupted with its lease kept then stopped, a failed one with a refused
  push, pushes, a change request, unpushed commits held, cleared and held
  again, an approval) and a workstream written directly before Phase 2 and
  baselined. It wipes every projected column, run status and attention item,
  rebuilds with `rebuildAllWorkstreams` and asserts the tables match what they
  held. No divergence was found.
- **`git.push.rejected` (not needed).** A refused push already reaches the log
  as `workstream.unpushed.held { refused: { kind } }`, which the projector
  folds into `unpushed_refused` and the refused-push attention; nothing would
  read a separate event.

The original plan:

- New events: `git.pushed { sha }`, `git.push.rejected { kind, detail }`,
  `change.observed { status }` (replacing direct `pr_status` writes),
  `forge.head.observed`.
- `head_sha`, `pr_status`, `unpushed_*`, `branch_base_sha`, `repo_ready`,
  `workspace_mode` and `runs.status` become projected; direct UPDATEs are
  removed. The claim gate and the attention read the same projected unpushed
  state.
- Checkpoint safe points come from `git.pushed`, not `git.commit`.
- Leases keep their in-memory fence for speed, but every transition is an
  event and the map is rebuilt from the log at boot.
- Guard: a test fails if code outside the projector writes a projected column,
  and a test asserts rebuild-from-log equals the live tables on a seeded
  database.

### Phase 3 — One derivation (D4)

Done (3a–3c):

- **3a:** `workstreamPresentation` (`packages/contracts/src/workstream-presentation.ts`)
  decides the state with its label and tone, the sidebar group, `active`,
  `needsAction` and the stopped banner from the view alone. The Rust port
  (`crates/contracts/src/workstream_presentation.rs`) is held to
  `fixtures/presentation.json`.
- **3b:** CI is an observation. `ci.observed` is appended when a read's
  state, status or conclusion changed (a failed read is not recorded, so a
  hiccup keeps the last known CI). `CiWatch` reads the CI of every workstream
  awaiting review once a minute, and the projector folds it into
  `workstreams.ci_status`. Every view carries `ci` and `presentation`. The
  API's five active-status lists are `ACTIVE_WORKSTREAM_STATUSES`; the
  supervisor's health reads the presentation (its `failed` check read a
  status nothing produces).
- **3c:** the app renders the presentation: the header, the sidebar row and
  its group, and the stopped banner. `BranchState` is the contract's
  `WorkstreamState`; the app keeps only glyphs and button tones. It no longer
  polls `/api/ci/summary` (removed) or combines a separate change read, which
  is what let the header and the sidebar disagree. A view without
  `presentation` (an older control plane, the cache) is presented here by the
  same Rust port.

The original plan:

- Add `presentation` to the workstream view: sidebar group, header state and
  tone, banner, needs action, active. Implemented once in contracts; the Rust
  port is fixture-tested like the existing contracts.
- The native app renders it and drops `sidebar_groups`, `BranchState::of` and
  the banner rule. API readers (views, planning, supervisor, voice) use the
  same `active` / `needsAction` functions.
- CI state is folded in as observations with their time, so the header and the
  sidebar cannot disagree about CI.

### Phase 4 — Versioned client cache (D7)

Done:

- The app reads each workstream's `version`. `workstreams::upsert` ignores
  an update older than the one held, and `merge_snapshot` keeps a workstream
  the stream already made newer when a snapshot read before it arrives (the
  host and the engineering screen both apply snapshots through it). A view
  without a version (an older control plane) is applied as before.
- The read cache already kept each entry's fetch time; a startup painted from
  it now says so in the status bar ("showing what was read 3 minutes ago")
  until the fresh snapshot lands. The cached body carries each workstream's
  version, which the merge above compares.
- A workstream chat view carries `version`, read before its page, so the
  page holds at least that state. The app refetches a transcript built from
  an older version than the stream last announced, so the transcript cannot
  lag the header.

The original plan:

- `upsert` and `apply_snapshot` ignore anything older than the version held.
- `read-cache.json` stores version and fetch time; a painted-from-cache screen
  says how old it is.
- The chat endpoint returns the workstream version it was built from, so the
  transcript and header can be matched.

### Phase 5 — The agent reads the same state (D6)

Done:

- `apps/api/src/domain/workstream-brief.ts` builds a workstream's state from
  its projection (the view with its `presentation`, `ci` and change request,
  the projected head and unpushed columns, the previous run, open attention
  items). It replaces `run-brief.ts`, which read columns ad hoc. A follow-up
  run's objective gets "Where this work stands": how the previous run ended,
  the state's label, whether the forge has the commits (or which computer
  holds them, with the refusal's fix), the pull request and its readiness,
  CI, and what waits on the user.
- `autopilot status [--json]` (grant `workstream.status`, served at
  `/api/agent/tools/status`) returns the same state and its lines, for the
  live run's own workstream only. The brief tells a run with the grant to
  check before it claims. A worker that predates the verb answers "unknown
  command"; workers now follow main by themselves.

The original plan:

- The run brief from Phase 0 is generated from the projection by a shared
  module, not assembled ad hoc.
- An agent tool (`autopilot status`) returns the workstream's projected state,
  so an agent can check rather than assume.

## 6. Open questions

1. **Runs as a projection.** Making `runs` fully projected touches lease,
   recovery and completion paths. Phase 2 can instead keep `runs` as a table
   but route every status change through events first. Recommended: full
   projection, done after Phase 1 lands.
2. **Retention.** Observation events (`change.observed` every 30 s) would grow
   the log. Recommended: append only when the observed value changes, as
   `change-sync` already does for its write.
3. **Existing data.** Columns written directly today need a one-time backfill
   event per workstream so a rebuild reproduces them.
