# Autopilot — M1

A self-hosted control plane for heterogeneous coding agents. The platform owns the
workstream, the git worktree, the branch, the lease and the event log; harnesses
(OpenCode, and later Codex/Claude/Grok) are plugged in as adapters.

This is **M1 — the spine**, built to be tested, not demoed. Everything below runs
locally with no cloud services and no Docker.

![Workbench](docs/media/workbench.png)

---

## Run it

```sh
pnpm install
pnpm dev
```

Then open **http://127.0.0.1:5180**.

`pnpm dev` starts three processes and prints their URLs:

| Process | What it does |
|---|---|
| `api` | Fastify control plane, PGlite (embedded Postgres 17), event log, worktree manager |
| `worker` | Runtime agent — enrolls, leases jobs, runs the harness adapter, streams events |
| `web` | Vite + React workbench |

First boot seeds a `Notes API` project with a real git repository and a local runtime.

Other commands:

```sh
pnpm reset        # wipe .data (database, repos, worktrees) and start fresh
pnpm typecheck    # tsc across all packages
pnpm shot <url>   # headless screenshot, used for the image above
```

---

## What to try

1. **Create a task.** `⌘N` (or *New task*). Leave the harness on `Scripted` — it does
   real work: writes files, runs `node --test`, commits. Watch the Activity tab stream.
2. **Watch the branch, not just the UI.** While it runs:
   ```sh
   git -C .data/repos/repo_notes.git worktree list
   ```
   Every run gets its own worktree and branch. Nothing is staged in a shared checkout.
3. **Merge it.** A completed run lands in *Ready to Merge* with a diff. *Merge to main*
   fast-forwards `main` in the bare mirror — check with
   `git -C .data/repos/repo_notes.git log --oneline main`.
4. **Trigger the approval gate.** Create a task with risk *High*. It parks in
   *Needs Action* with no run started. Approve it and the run queues; deny it and the
   workstream is cancelled. The gate is enforced on the command path, not in the UI.
5. **Break the worker.** Stop the worker process mid-run. After 30s the lease expires,
   the run turns *stalled*, and a Retry item appears. Restart the worker: its late
   writes are rejected with `stale lease epoch` — the fencing token doing its job.

---

## Architecture

```
apps/api/src/db/          schema + PGlite/pg driver
apps/api/src/domain/
  store.ts                the single write path: append events → project → broadcast
  projector.ts            pure fold over the event log (status + attention + stats)
  commands.ts             task.create, approval.resolve, retry, cancel, integrate
  repo-manager.ts         bare mirrors, per-run worktrees, fast-forward integration
  worker-hub.ts           enrollment, leases, fencing, heartbeats, reconciliation
  views.ts                read models
apps/web/src/             workbench shell (sidebar, Monitor/Focus, diff, activity)
packages/contracts/       zod schemas shared by api, worker and web
workers/runtime-agent/    runtime daemon + adapters (scripted, opencode)
```

Five rules hold the thing together:

1. **One write path.** Commands append events; state is a projection. Nothing writes
   `workstreams.status` directly.
2. **Deterministic projection.** `project(events)` is pure. Boot replays every
   workstream from the log, so a restart reconciles instead of trusting stale rows.
3. **Leases with fencing tokens.** Every write from a worker carries `(leaseId, epoch)`.
   A resurrected worker with a stale epoch is rejected — heartbeats alone cannot do this.
4. **Idempotency.** Commands take an idempotency key; the response is replayed on retry.
5. **Server-owned state.** The browser renders snapshots and deltas; sidebar grouping and
   attention are computed server-side, so reconnect cannot produce a divergent view.

### Worktrees and branches

This is the part the design is built around.

```
.data/repos/<repoId>.git                  bare mirror — the only shared object store
.data/worktrees/<wsId>/home               the workstream branch  (agent/<slug>-<id>)
.data/worktrees/<wsId>/runs/<runId>       one branch per attempt (run/<runId>)
```

* Each run works in its **own worktree**, branched from the workstream branch. Two
  agents can therefore work on one repository simultaneously without touching each
  other's checkout — no stashing, no checkout races, no dirty-tree bleed.
* The platform — not the harness — decides the branch and makes the commit. Harnesses
  that manage worktrees internally still operate in the directory we hand them, so the
  PR stays a single clean branch.
* On completion the run branch is fast-forwarded into the workstream branch, and
  *Merge to main* fast-forwards `main` with a compare-and-swap ref update. If `main`
  moved underneath it, the merge fails loudly instead of rewriting history.
* Worktrees are registered in the `worktrees` table, so a run's workspace is always
  attributable.

Git refuses to check the same branch out twice, so "many agents on one branch" is
implemented as *many run branches forked from one workstream branch*. That is the only
model that stays correct under concurrency; anything else serialises or corrupts.

### Harness detection

The platform does not assume which agent CLIs exist. Each runtime probes its own
machine and reports what is installed, what version, and whether it can actually start.
Routing is chosen from that report.

```
pnpm harnesses            # table of every harness in the catalogue
pnpm harnesses --json     # machine-readable
pnpm harnesses --debug    # every PATH candidate that was probed
```

Detection semantics worth knowing:

* **Bundled CLIs count.** A GUI app can ship its CLI inside the bundle and only link it
  onto PATH during an "install command line tool" step — so the catalogue also probes known
  bundle locations (`extraPaths`), which is how DeepSeek Harness is found here.
* **Every PATH candidate is probed, not just the first.** A stale npm shim can shadow a
  working Homebrew install; the first match is then the broken one. The runtime prefers
  whichever installation answers `--version` successfully and reports the ones it passed
  over (`others`).
* **`broken` is a real state.** Installed but unable to start (missing platform payload,
  wrong arch, failing version flag) is reported as broken with the underlying error, and
  is never routed to. A requested-but-broken adapter fails at `task.create` with the
  reason instead of queueing a run that can only fail later.
* **Detection is live.** Probes run on registration and every 45s; a harness installed
  while the runtime is up appears without a restart, and one removed disappears.
* Adapters are separate from detection: a harness can be `ready` with no adapter yet
  (Claude Code and Codex currently are), and is then shown but not offered for routing.

To check what the running system sees:

```bash
curl -s localhost:3001/api/harnesses | jq '.harnesses[] | select(.installed)'
```

The sidebar shows the same data, including a broken install (amber) with the reason on
hover.

### Harness configuration

Most agent CLIs already support several identities as separate config directories
(`CLAUDE_CONFIG_DIR` for Claude Code, `XDG_CONFIG_HOME` for OpenCode, `CODEX_HOME` for
Codex). Autopilot builds on that rather than inventing a settings schema:

* **Detected, then imported.** Any `~/.claude*` variant, `~/.config/opencode`, `~/.codex`,
  `~/.grok` is offered as a one-click import in the harness panel (click a harness in the
  sidebar). A manual path is accepted too.
* **Allowlist, not dump.** A profile captures configuration only — `settings.json`,
  `CLAUDE.md`, `agents/`, `skills/`, … Session transcripts, telemetry, shell snapshots and
  anything matching credential patterns are never copied. Pointing an import at a secrets
  file is refused outright.
* **Snapshot, not reference.** Files are copied at import time, so editing a live config
  does not silently change a run under way. Re-importing the same name refreshes it.
* **Per-run delivery.** The snapshot travels with the lease; the worker writes it inside
  the run's git dir and points the harness at it. Two runs can use two configs
  concurrently, and the harness only sees the one the task selected.
* **Profiles are harness-bound.** Selecting a Claude profile for an OpenCode run is
  rejected at `task.create` rather than failing inside the harness.

### Adapters

One adapter per harness; all of them share the same contract (platform owns the
branch and the commit, harness runs non-interactively in the worktree).

| Harness | Adapter | Non-interactive interface | Verified |
|---|---|---|---|
| OpenCode | `opencode` | `opencode run --format json` | end-to-end |
| Codex CLI | `codex` | `codex exec --json` | end-to-end |
| Claude Code | `claude` | `claude -p --output-format stream-json` | blocked: needs `claude /login` |
| Antigravity | `antigravity` | `agy -p` | blocked: needs a writable `~/.gemini/antigravity-cli` |
| Grok Build | `grok` | `grok -p --output-format streaming-json` | blocked: needs `grok login` |
| DeepSeek Harness | `dsh` | `dsh headless --json` | blocked: needs a writable `~/.dsh` + API key |

Two rules the adapters follow, both learned the hard way:

* **Spawn the binary detection verified, not the name.** PATH can hold a broken
  install ahead of a working one (`~/.n/bin/codex` shadowing
  `/opt/homebrew/bin/codex`); detection probes all of them and reports the one
  that answers, so adapters spawn that absolute path.
* **Isolate state, link credentials.** A per-run home keeps concurrent runs from
  sharing one session database, and makes runs work on read-only homes. Auth
  files are symlinked from the real home into it, so a settings-only profile
  does not silently lose the login.

Per-harness settings (permission modes, sandbox policy, reasoning effort, …) are
declared in the harness catalogue and rendered generically; see
`HarnessSettingField`.

### Repository providers

Where a change goes is a provider, not a GitHub-shaped assumption:

```
GET /api/providers     # github · gitlab · local, with who is authenticated
```

* **GitHub** — `GITHUB_TOKEN` / `GH_TOKEN`, or the `gh` CLI's stored credentials.
* **GitLab** — `GITLAB_TOKEN`, or `glab`.
* **Local mirror** — no remote; integrates by fast-forward. Modelled as a provider so
  "unconfigured" always has a defined behaviour.

`project.create` registers a repo by URL and clones its mirror immediately, so a bad
remote fails at creation. `workstream.openChange` pushes the workstream branch **from the
bare mirror** (never a worktree, so what is reviewed is exactly what was committed) and
opens the PR/MR. The review link is derived from the event log, so a rebuild cannot lose
it.

Credentials are detected, never assumed: a missing token is reported in the UI as
"no credentials — set GITLAB_TOKEN…" rather than failing at push time.

---

## Current limits

Honest list, so nothing here is mistaken for finished work.

* **The scripted adapter is the default.** It is deterministic and does real git and
  test work, but it is not an LLM. The OpenCode adapter is implemented against
  `opencode run --format json` (CLI 1.18.x) and is selectable in the New Task dialog —
  it runs end-to-end (a real run creates files, and the platform commits them). Each run
  gets its own harness data home inside the run's git dir, so concurrent runs do not
  share one session database.
* **No authentication.** Single-user, loopback only. The approval *gate* is real and
  enforced in the command path; identity is not.
* **No Jev / routing model.** `routing.decided` is emitted with a deterministic policy.
  The record shape is in place; the classifier is not.
* **No PR status sync yet.** Autopilot records that it opened a change request; it does
  not yet track review comments or merges (needs webhooks or polling).
* **No previews, MCP, or mobile.** Deliberately deferred — see
  [docs/architecture/00-core-components.md](docs/architecture/00-core-components.md).
* **Single worker, concurrency 1.** The protocol supports more; the hub dispatches to
  one free worker at a time.
* **Docker Compose is included but unused for now.** The Docker daemon on this machine
  cannot write its containerd metadata store (`input/output error`), so Postgres runs as
  PGlite instead. Set `DATABASE_URL` to use a real Postgres — the SQL is the same.

## Troubleshooting

**`Cannot find native binding` / `dlopen ... different Team IDs`.**
Some Node builds (including app-bundled hardened runtimes) refuse to load ad-hoc-signed
native addons. `scripts/dev.mjs` prefers `~/.n/bin/node`, then Homebrew Node. Override
with `AUTOPILOT_NODE=/path/to/node pnpm dev`.

**Ports.** `3001` (api) and `5180` (web) must be free. Web is bound to `127.0.0.1`.
