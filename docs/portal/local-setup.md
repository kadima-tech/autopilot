# Local setup

Everything runs on one machine with no cloud services: the control plane, a
worker and the native app. The control plane and worker also run on Linux
(that is what the Docker image does); the native app is macOS-focused today.

## Prerequisites

- Node 22 or later and pnpm (the version is pinned in the root `package.json`
  as `packageManager`; `corepack enable` picks it up).
- Rust 1.90 or later (`rust-version` in `Cargo.toml`). The control plane's
  Rust server, the worker and the native app are all in the one Cargo
  workspace, and `target/` holds their build output.
- Docker on every computer that runs a worker (Docker Desktop, OrbStack or
  Colima on macOS, Docker Engine on Linux), running and usable by the
  worker's user. Projects whose compose file declares services (a database,
  say) run them in it. The worker checks it at start and every rescan: that
  Docker is installed, that it answers, and that a port it publishes on
  `127.0.0.1` reaches the worker (with a small `busybox` container). A
  computer that fails is shown as not ready, with the fix, in the project's
  Services panel and is not leased that project's workstreams.
- git. At least one coding agent CLI (Claude Code, Codex, OpenCode, …) if you
  want runs to do real work; `pnpm harnesses` shows what the worker finds.

## Run the stack

```sh
pnpm install
pnpm dev
```

`pnpm dev` (`scripts/dev.mjs`) builds and starts two processes and restarts
them when an update asks it to:

| Process | What it is |
| --- | --- |
| `api` | `autopilot-server` (`apps/server`): owns the port and the database, answers every route and runs the plugins (built-in ones compiled in, installed ones in `autopilot-plugin-runner`). |
| `worker` | `autopilot-worker` (`apps/worker`): enrolls this computer, leases work and runs harnesses. |

Then start the client in another terminal:

```sh
pnpm native
```

`pnpm native` builds the native app and attaches it to the running stack (it
starts `scripts/dev.mjs` itself when nothing answers). The first boot seeds a
`Notes API` project with a real git repository and a local runtime, so there is
something to try straight away. Check the control plane answers:

```sh
curl -s http://127.0.0.1:3001/api/health
# {"ok":true,"now":"…"}
```

## Where things live

| What | Where |
| --- | --- |
| API port | `PORT`, default 3001. Without `AUTOPILOT_API_TOKEN` it binds to `127.0.0.1` only and refuses any other address. |
| Data (database, repositories, worktrees, attachments) | `DATA_DIR`, default `.data` in the checkout. Never commit it. |
| Database | Embedded PGlite in `DATA_DIR/pgdata-native`, or Postgres when `DATABASE_URL` is set. See [The Rust control plane](../server.md#the-database). |
| Configuration | A `.env` in the checkout is read by `scripts/dev.mjs` and the API on every launch; exported variables win. `.env.example` lists the optional ones. |

## Settings you are likely to need

| Variable | Effect |
| --- | --- |
| `PORT`, `DATA_DIR` | Port and data directory, as above. |
| `DATABASE_URL` | Use this Postgres instead of embedded PGlite. `docker compose up -d postgres` starts one matching the commented example in `.env.example`. |
| `AUTOPILOT_API_URL`, `AUTOPILOT_API_TOKEN` | Point `pnpm native` (and a worker) at another control plane, with its operator token. |
| `AUTOPILOT_MAX_CONCURRENT_RUNS` | How many runs this machine executes at once (default 4). |
| `LINEAR_API_KEY`, `GITHUB_OAUTH_CLIENT_ID` | Fallback credentials for the Linear and GitHub Issues integrations. |

The Rust server's own settings (`AUTOPILOT_PLUGIN_RUNNER`, `AUTOPILOT_DB_RECOVERY`, …) are listed in
[The Rust control plane](../server.md#settings); running on a server with
authentication is in [Deployment](../deployment.md).

## A second, throwaway stack

Give each instance its own port and data directory. This is also how to try a
change without touching your main data:

```sh
PORT=3055 DATA_DIR=.data-preview/my-change pnpm dev
AUTOPILOT_API_URL=http://127.0.0.1:3055 pnpm native
```

Delete the data directory when you are done. `pnpm reset` wipes the default
`.data` (database, repositories and worktrees) and starts fresh.

## Checks to run before a change

Run the checks for what you touched; CI (`.github/workflows`) runs them too.

| You changed | Run |
| --- | --- |
| TypeScript anywhere | `pnpm typecheck` |
| The contracts | `pnpm contracts:test`, `pnpm contracts:clippy` |
| The plugin host or a built-in plugin | `pnpm test` |
| The Rust server | `pnpm server:test`, `pnpm server:clippy` |
| The worker or a harness crate | `pnpm worker:test`, `pnpm worker:clippy` |
| The native app | `pnpm native:test`, `pnpm native:clippy`, `pnpm native:build` |
| Routes, commands, MCP tools, plugins, crates or any doc | `pnpm docs:check` (and `pnpm docs:generate` to update the reference) |

The rules for changes themselves (one implementation of everything, contracts
in both languages in the same commit, how to take screenshots of the native
app) are in [Repository rules](../../AGENTS.md).

## When something goes wrong

- **The port is taken.** Another stack is running; stop it or use another
  `PORT`.
- **The database will not open after a crash.** `AUTOPILOT_DB_RECOVERY=1`
  starts the embedded engine with damaged pages zeroed. Back up `DATA_DIR`
  first.
- **The worker finds no harness.** `pnpm harnesses` lists what it detects
  on this machine; a harness is offered only once it has a configured account.
- **A native app build fails after pulling.** `cargo` rebuilds the changed
  crates; if a plugin build added by `pnpm native:plugins` is the cause,
  `pnpm native` starts the app without plugins when that build fails.
