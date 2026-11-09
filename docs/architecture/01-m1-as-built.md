# M1 as built

Mapping between [00-core-components.md](00-core-components.md) and what actually ships
in M1, plus the decisions that were made while building it.

## Status

| # | Component | State | Notes |
|---|---|---|---|
| C1 | Domain & event model | **Done** | task/run/session split, `events` append-only, projections rebuilt by replay |
| C2 | API + durable stream | **Done** | `POST /api/commands`, SSE with seq cursor, idempotency keys, boot reconcile |
| C3 | Worker protocol | **Done** | enroll, capabilities, lease, heartbeat, **fencing epoch**, stall detection |
| C4 | Harness adapter contract | **Done (one adapter verified)** | `scripted` verified end-to-end; `opencode` written, unverified in this environment |
| C5 | Workstream + attention projection | **Done** | pure `project(events)`, dedupe keys, approval and failure/stall attention |
| C6 | Workbench shell | **Done** | sidebar groups, project tabs, Monitor/Focus, ⌘K, diff, activity, persisted selection |
| C7 | Worktree isolation & evidence | **Done** | bare mirror + per-run worktree + branch integration + diff |
| C8 | Identity & approval gate | **Partial** | gate enforced in the command path; no identity/RBAC yet |
| C9 | Routing slot | **Stub** | `routing.decided` recorded with a deterministic policy |
| C10 | Desktop shell | **Done** | Electron window owns the local stack, tray/dock, native attention notifications |

Deferred by design: Jev, MCP, project cockpit, PR webhooks, previews, mobile, multi-account
usage, Swarm/Portainer deployment. Change-request mergeability is polled rather than
webhooked.

## Decisions taken during the build

**PGlite instead of Docker Postgres.** The Docker daemon on this machine fails to write
its containerd metadata store, so `docker compose up` cannot pull images. PGlite is
Postgres 17 compiled to WASM and persists to `.data/pgdata`. The SQL is unchanged; set
`DATABASE_URL` and the same schema runs against real Postgres through `pg`.

**Worktree per run, not per workstream.** Git refuses two checkouts of one branch, so
"multiple agents on one branch" is implemented as many run branches forked from the
workstream branch and fast-forwarded back on completion. This is the only variant that
stays correct when runs overlap.

**Platform owns the commit.** Adapters are handed a directory and told not to commit;
the runtime commits and reports the SHA. That keeps the branch topology independent of
harness behaviour — which matters because some harnesses create their own worktrees.

**PR rules belong in the prompt, not in folklore.** "Done" is a contract every harness
receives, not a convention the reviewer hopes the model remembers. It is defined once in
`packages/contracts`, composed into every adapter's prompt, and mirrored as a checked-in
skill; a test keeps the copies aligned. See [02-pr-skill.md](02-pr-skill.md).

**A run owns its ports and processes, not just its files.** A worktree does not stop an
agent's `pnpm dev` from colliding with the app that launched it. The runtime injects a
reserved `PORT`/`WEB_PORT` pair, `DATA_DIR` and `TMPDIR` under the run's git dir at the
harness spawn boundary, and runs the harness in its own process group so cancellation,
timeout and normal exit reap every descendant. Port collisions and leaked dev servers
therefore stay inside the run that caused them.

**Stalled is a first-class run state.** A lease that expires produces `run.stalled` and
an urgent *Retry* attention, rather than a silent hang. The resurrected worker is fenced
off and its writes are rejected (verified).

**Boot rebuilds projections.** `rebuildAllWorkstreams()` replays the log at startup. It
is cheap now and makes "derived state can be reconstructed" an operational property
rather than an assertion.

**Approval creates the run row up front.** `task.create` inserts the run in
`pending_approval`, so a denial cancels a real run (a real event, a real state) instead
of leaving a dangling task.

**The platform, not the harness, owns approval.** A headless harness cannot answer its
own permission prompt, and a blanket "allow everything" flag is not an approval
policy. So the harnesses are started non-interactively (Codex and DeepSeek Harness
`approval_policy=never`, Antigravity `--dangerously-skip-permissions`, Grok
`--always-approve`) and the Autopilot approval record is the only thing that can move a
`pending_approval` run into the queue. The gate follows a task through retries and
follow-up runs, and a request cannot switch it off for high or critical risk.

**The desktop shell supervises the dev stack, it does not fork the platform.**
`pnpm app` starts `scripts/dev.mjs` as one child and loads the existing Vite
workbench. That keeps the update flow, hot reload, and data directory identical
between browser and app. Attention is polled from `/api/snapshot` in the main
process (not the renderer), so hidden windows and background-tab throttling
cannot suppress a notification. The diff is a pure function with `node:test`
coverage: baseline items only badge, genuinely new items notify once, and a
resolved item can notify again if it returns.

## Verified end-to-end

- create → lease → worktree → files written → `node --test` → commit → integrate → `ready_to_merge`
- merge to main via compare-and-swap ref update; `main` advances
- high risk → `pending_approval` → approve → run queues → completes
- high risk → deny → run cancelled, workstream `cancelled`
- worker frozen mid-run → lease expires → `run.stalled` + Retry attention
- worker resumed → `stale lease epoch` rejection (fencing)
- SSE reconnect from an old cursor → full replay, no gaps
- research task → docs-only change, no code, still a first-class workstream

## Next: M2

1. **Verify the OpenCode adapter** on a machine where it can run, and record its event
   fixtures as a conformance test.
2. **Run comments** — the `run.message` command exists; the adapter ignores it. Wire it
   through so "clarification needed" is a real two-way interaction.
3. **Lease hand-back** — when a worker restarts, let it re-attach to runs whose worktree
   it still owns instead of abandoning them.
