# Running Autopilot on a server

Autopilot normally runs entirely on one computer. This guide runs an always-on
**control plane and one runtime worker** as containers on a Docker Swarm (the
example stack works with `docker stack deploy` or as a Portainer stack, on
amd64 or arm64 nodes such as a Raspberry Pi 4), and connects the native app
and other machines to it.

```
 native app ──────────https──► TLS reverse proxy / tunnel ─┐
 LAN native app ──────http───► reverse proxy :80 ──────────┤
                                                            ▼
                              autopilot-api  (control plane)
                                │   │
            DATABASE_URL ───────┘   └── ws /api/worker ── autopilot-worker (Claude Code, Codex, OpenCode)
            Postgres `db`                                      │
                                autopilot_data volume (/data) ─┘  same node, same path
```

Nothing here deploys itself. The steps below are run by hand once the images
are built and pushed.

## Decisions

### Postgres, not PGlite

The stack uses a Postgres server reachable as `db` on an external overlay
network named `shared` (`AUTOPILOT_DB_HOST` names another service) through
`DATABASE_URL`, with its own `autopilot` role and database. Reasons:

- PGlite is single-process with no cross-process locking. `acquireDataDirLock`
  guards it with a pid file, and every container's main process is pid 1, so
  the guard cannot tell two API containers apart. A real server removes the
  failure mode instead of relying on placement.
- The recent PGlite history (too-large-to-boot recovery, WAL checkpoints, index
  rebuilds, WASM aborts under memory pressure) is the wrong risk profile for an
  unattended small server.
- A Postgres server you already run comes with its own placement and backups.

The API still keeps git mirrors, worktrees and attachments on disk, so it still
needs the `autopilot_data` volume, and it still runs as exactly **one replica**
with `update_config.order: stop-first`: run leases and the worker hub are held
in the API's memory.

### Authentication

Before this change the API was unauthenticated because it only listened on
`127.0.0.1`. Now:

| Setting | Effect |
|---|---|
| no `AUTOPILOT_API_TOKEN`, loopback bind (default) | unchanged zero-config local dev |
| `AUTOPILOT_HOST` is not loopback and no token | the API refuses to start |
| `AUTOPILOT_API_TOKEN` set | every `/api` route needs `Authorization: Bearer <token>` or a session cookie |

- **Native app and scripts:** send the bearer token (`AUTOPILOT_API_TOKEN`).
- **API clients that need cookies:** `POST /api/auth/login` exchanges the token
  for an `HttpOnly`, `SameSite=Lax` session cookie (`Secure` behind HTTPS)
  derived from the token by HMAC, valid 30 days. Rotating the token signs every
  session out. Cookie-authenticated writes must carry a same-origin `Origin`,
  and CORS is closed while auth is on.
- **Workers:** a runtime enrolls with the shared secret `AUTOPILOT_WORKER_TOKEN`
  (defaults to the API token). An unknown `RUNTIME_ID` presenting it is
  registered on first hello. While auth is on, the seeded
  `rt_local`/`dev-local-token` credential is never accepted.
- **Still public:** `/api/health`, `/api/auth/*`, and the endpoints that already
  check their own scoped bearer tokens (`/api/agent/tools/*` run tokens,
  `POST /api/planning/tools`, `POST /api/mcp` client tokens, `/api/git/*` lease
  tokens).

Tokens can be given as `<NAME>_FILE` pointing at a file (for Swarm secrets).
Each must be at least 24 characters.

### Workspace transports: shared disk or git

Starting a ticket does not touch git: it records the workstream and queues its
run. What happens next depends on where the workstream's branch lives (see
*Where a branch lives* below), which the first runtime to claim the run
decides. A runtime reaches its work in one of two ways, chosen per runtime when
it connects:

| Mode | When | How a workstream turn runs |
|---|---|---|
| `shared` | the runtime reads back the API's `<DATA_DIR>/install-id` (same disk, same path) | in the API's worktree, by path. Fastest; unchanged from before. |
| `git` | it cannot read the file, advertises `workspaces: ["git"]`, and the API found `git http-backend` | in the runtime's own clone: fetched from and pushed to the forge (a `forge` workstream), or to the API over `/api/git/<repoId>.git` (a `mirror` workstream) |
| none | neither (a runtime older than the git transport) | no leases; it stays connected and visible, and the API logs why |

At boot the API writes `install-id`, every `hello.ok` names it, and the runtime
answers with what it read. The API log says which mode each runtime got
(`shares this data directory`, `takes leases over git`, or `receives no leases`).

#### Where a branch lives: forge or mirror

Each workstream has a mode (`workstreams.workspace_mode`), fixed by the first
runtime that claims one of its runs and kept for its life:

| Mode | Fixed when the first claim is by | What the API does with the repository |
|---|---|---|
| `forge` | a `git` runtime that advertises `forgeWorkspace`, for a repository whose remote is on a registered forge that has a git credential the API can seal to that runtime | Nothing. No clone, no checkout, no fetch, no pack, no merge, no diff. It stores the branch name and the head commit the worker reports (`workstreams.head_sha`). |
| `mirror` | any other runtime: a `shared` one, a `git` one for a repository with no remote, a remote on no registered forge or no credential, or a worker older than forge workspaces | Today's model: a bare mirror under `DATA_DIR/repos`, a checkout under `DATA_DIR/worktrees`, and for a `git` runtime the `/api/git` endpoint. The mirror is cloned (if missing), the base fetched and the branch created when that first claim happens; the run is leased once that is done. A failed clone or fetch (both stop after 30 minutes) fails the run with the reason. |

In `forge` mode:

- The worker fetches the base and the workstream branch from the forge, creates
  the branch from the base when the forge has none, and pushes it back to
  `refs/heads/<branch>` with `--force-with-lease` on the head it fetched. **The
  branch appears on the forge as soon as a run commits, before any pull
  request exists.** A run that commits nothing creates no branch.
- **The forge credential needs push rights** to the repository (for GitHub, the
  `repo` scope, plus `workflow` so a run can change `.github/workflows/` and
  `read:packages` so it can install private GitHub Packages; the OAuth
  connection requests all three, and `GITHUB_OAUTH_SCOPE` overrides them). It travels in the lease sealed to the runtime's approved key.
  A run on a `forge` workstream whose credential is missing fails with that
  reason; it never falls back to the mirror, which does not hold the branch.
- The lease names the head the API last recorded. The worker accepts the
  forge's branch when it is that commit or a descendant (someone pushed on top);
  a branch that was rewritten or deleted fails the run rather than being built
  on. A push the forge refuses because the branch moved during the run fails
  the run too, and nothing is overwritten.
- **The credential is renewed when it is needed.** The one in the lease is
  as fresh as the moment the lease was granted, and a forge token can expire
  while the agent works (a GitHub App user token lasts eight hours, and the
  API renews it only in its last minute, so a lease can be handed a token with
  under a minute left). The lease therefore names `forge.refreshUrl`
  (`POST /api/agent/tools/forge-access`, authorised by the lease's run token).
  Before a forge command the worker asks there for the credential as it is
  now whenever the one it holds is more than 30 seconds old, and when the
  forge refuses a credential it asks once more and repeats the command once.
  The answer is sealed to the leased runtime's key, covers only the lease's
  own repository, and is refused once the run has finished. No token is
  logged. A control plane without the route, or a worker that does not know
  it, keeps using the leased credential as before.
- **A push that fails does not lose the work.** The run fails with a message
  that says the work is committed on that computer and was not pushed, the
  forge's own words for why, and that the next run there pushes it. The
  commits stay on the branch in that computer's checkout: the next run starts
  from them (it says how many it found, and the agent is told), and pushes
  them when it ends, even if it changed nothing itself. Commits that no longer
  continue the forge's branch are not dropped either: they are kept under
  `refs/autopilot/unpushed/<workstream>/<time>-<sha>` in the worker's
  repository cache, and the run says so.
- **Unpushed commits pin the workstream to the computer that holds them.**
  `complete` carries `unpushedHead` when the worktree holds commits the remote
  did not take. The API records the runtime and the commit on the workstream
  and leases that workstream's runs only to that runtime; a queued run says
  "Waiting for <computer>: it holds this workstream's unpushed commits", and
  says so when that computer is offline. The pin goes when that runtime
  reports a pushed head. Nothing expires it: when the computer will not come
  back, discard the commits from the workstream's attention item (the
  `workstream.unpushed.discard` command), and the next run starts on any
  computer from what the forge has. Discarding stops the waiting; it deletes
  nothing from that computer's checkout.
- **A refusal that would repeat stops the runs.** `complete` carries
  `pushRefused: { kind, retryable }`. A moved branch or an unrecognised failure
  is retried by the next run as above. A refused credential, a GitHub Actions
  workflow change without the `workflow` scope, or a protected branch, hook or
  repository rule (`retryable: false`) is recorded on the hold: no run is
  leased (a queued run says "Waiting for the push to be retried" and what to
  fix), and the attention item offers **Try the push again** (the
  `workstream.unpushed.retry` command, which lets a waiting run lease or
  retries the failed one) and **Discard**.
- A pull request cannot be opened for a branch the forge does not have. The
  request then says "This workstream's branch is not on <forge> yet: its last
  run did not push. Send a message or retry to push it."
- `complete` carries the head, the diffstat and changed paths of the branch
  against its base, and for a conflict-fix run whether the base now merges. The
  API opens the pull request for a branch the forge reports ahead of its base,
  without pushing; merge conflicts are read from the pull request, and a merge
  or a merge made in the browser is recorded without syncing anything.
- The Changes tab reads the forge's comparison. GitHub returns at most 300
  files and leaves out very large patches; the tab then says so and links to the
  full comparison.
- A terminal cannot be opened on the control plane: the checkout is on the
  worker. The request says which computer last ran the workstream.
- Design grounding reads the project's first repository from its mirror. When
  there is none (a project only ever worked on in `forge` mode) the grounding
  lists what it could not read; it does not clone.

A `forge` workstream is only leased to runtimes that push to forges, and a
`mirror` workstream never to one that would work on it from the forge: its
commits are not there. **Workstreams started before this existed are `mirror`.**
When the only connected runtimes work from the forge, such a run stays queued
and its chat says to start the ticket again as a new workstream; nothing is
migrated.

For a control plane on a small machine with workers elsewhere, every forge
repository runs in `forge` mode and `DATA_DIR/repos` stops growing. Adding a
forge repository to a project no longer clones it either. Mirrors that are
already there are left on disk.
What still runs git on the API is `mirror` mode, where its memory is bounded by
the mirror's own config (`pack.threads=1`, `pack.windowMemory=64m`,
`pack.deltaCacheSize=32m`, `core.packedGitLimit=128m`,
`core.packedGitWindowSize=16m`, `core.deltaBaseCacheLimit=32m`).

**Git mode, `mirror` workstreams.** Each lease carries a `git` block: the endpoint, the branch, its
tip, the base ref, a lease token and, for a repository with a network remote,
the forge (`forge.url`, plus the forge's git credential sealed to the runtime's
approved X25519 key). The worker fetches the base branch, and with it nearly
all of the repository, straight from the forge (GitHub via the app's GitHub
connection, `GITHUB_TOKEN` or `gh`), so the API serves only the workstream's
own commits. If the forge cannot be reached, the worker logs why and fetches
the base from the API instead. The credential is opened in the worker's memory
and passed to the worker's own `git fetch`/`git ls-remote` and to the harness
child's `GIT_CONFIG_*` environment, so the run can fetch and inspect the
repository itself. It is never written to a git config file, a remote URL or a
log. The run records the exact base commit it fetched (`run.started`) and a
refused credential fails before the harness and marks the forge's existing
reconnect state. The worker keeps one bare cache per
repository and one worktree per workstream under `AUTOPILOT_WORKER_DATA_DIR`
(default `DATA_DIR/runtimes/<id>` when `DATA_DIR` is set, else
`~/.autopilot/runtimes/<id>`), checks out the lease's head, runs the harness and
the usual platform commit, then pushes to `refs/autopilot/runs/<runId>` and
sends `complete` with that sha. The API checks the pushed ref equals the sha,
fast-forwards the workstream branch and its own worktree to it, and only then
runs the completion lifecycle (diff stats, pull request). PM, breakout and
design turns need no repository: they run in the worker's `scratch/` directory
with their context sent in the lease. Tool callbacks use the address the
worker connected to, not `AUTOPILOT_API_URL`.

**Merging or archiving cleans up checkouts.** When a workstream finishes (its
change request merges, or it is archived), the API removes its checkout
(`DATA_DIR/worktrees/<id>`) and connected git runtimes are sent
`workspaces.release`, which removes their worktree. Only the checkout's HEAD
commit is kept, under `refs/autopilot/released/<id>` in the repository (the
API's mirror, or the runtime's repository cache); uncommitted files are not
kept, since every run's work is committed by the platform. A `forge` workstream
has no API checkout, and its branch stays on the forge. The bare repositories
are otherwise left as they are; pruning them is not done yet. A runtime that was
offline gets the most recently finished workstreams when it next connects, and
the API removes its own leftover checkouts of finished workstreams when it
starts. A workstream with a run in flight keeps its checkouts. Restoring or
following up on a workstream changes nothing on disk; its next run checks the
branch out again.

The endpoint is not behind the operator token. Each request needs the lease's
own token, which works only for that lease's repository and only while the
lease is held; fetches see only the workstream branch, the base and the push
ref; pushes may write only the push ref (a pre-receive hook refuses everything
else, including deletions). The operator token does not open it. Put the API
behind HTTPS (the Cloudflare tunnel) when workers connect from outside the LAN,
since the token travels with every git request.

`AUTOPILOT_WORKER_TRANSPORT=git` makes a runtime use git mode even when it can
see the data directory (a sandboxed worker on the API's host, or testing).

The stack still pins its own worker to the API's node and volume, so that
worker uses shared mode. Workers elsewhere (your laptop, a second server) use
git mode.
The API's image must include git's `http-backend` (Debian's `git` package
does).

### A checkout on your computer, with the control plane elsewhere

The control plane cannot open a folder on your Mac, and it does not try.
Choosing or dropping a folder in New project or Add repository reads it on the
Mac: the app asks git for `origin`, the default branch and the name, and sends
the **remote** as the repository, plus where the folder is
(`localCheckout { path, machineId }`, stored in `repo_local_sources`). The
repository then works from its forge like any other; the control plane clones
nothing and never reads that path.

- **The seed.** A worker on the same computer as the folder (same machine id
  as the app reported) gets the path in its lease. When its repository cache
  does not have the base yet, it fetches from the folder first, so the forge
  download that follows is small. The folder is only a head start: the worker
  never pushes to it, never starts work from its branches, and carries on
  from the forge when it has moved or gone.
- **Work that exists only in the folder is not in a run.** Runs start from the
  remote. The dialog says when the default branch has commits the remote does
  not, or was never pushed.
- **No remote.** The dialog offers to create a private repository on a
  connected forge and pushes the folder's branches to it from the Mac. The
  control plane creates the repository and hands the app the forge's git
  credential sealed to the app's device key (an approved device; otherwise
  git's own sign-in on the Mac is used). When the push fails, the message names
  the new repository's URL and the commands to push by hand; the folder is not
  changed.
- **An older app** that still sends a folder as the remote URL gets "That
  folder is on your Mac, not on the control plane…" instead of a clone attempt.
  Where the control plane does see that path (a single-machine install, or
  `sourcePath` from the Conductor import), it is used as before.
- **Local configuration** the folder holds outside git (`.env` and the like)
  can travel with the project: see [the project vault](project-vault.md).

### Harness credentials

Nothing is baked into the image. The worker image installs the CLIs
(`claude`, `codex`, `opencode`); credentials arrive one of two ways:

1. **Environment** (set in the stack): `CLAUDE_CODE_OAUTH_TOKEN` from
   `claude setup-token` (a long-lived subscription token; run it on any machine),
   `OPENAI_API_KEY` for Codex, provider keys such as `DEEPSEEK_API_KEY` for
   OpenCode.
2. **Interactive login inside the container**, persisted in named volumes:
   `autopilot_claude` (`/home/node/.claude`, also `CLAUDE_CONFIG_DIR`),
   `autopilot_codex` (`~/.codex`), `autopilot_opencode_config` and
   `autopilot_opencode_data` (OpenCode's config and `auth.json`).

A run fails with `credential rejected: <harness> refused <VARIABLE>. Rotate it
in Settings. (<harness> said: …)` only when the harness CLI itself exited
saying its key or sign-in was refused; the harness's own first line is kept in
the message. A failure of any step around the harness (fetching the
repository, restoring attachments or project files, the commit, the push) is
reported in that step's own words and never as a rejected harness credential.

The control plane never sees harness credentials. Forge access lives on the API,
which opens pull requests, clones and pushes `mirror` workstreams, and hands
the credential (sealed) to the worker of a `forge` workstream. It uses, first
usable wins:

1. `GITHUB_TOKEN` / `GH_TOKEN` in the stack environment, an explicit override;
2. the GitHub connection made in the app (connect GitHub on a project; the
   OAuth credential is shared by the install and refreshed before it expires);
3. `gh auth token`, on a developer machine.

The same token authenticates the REST calls and git itself. It is handed to each
git command through `GIT_CONFIG_*` variables (a credential helper that reads it
from the environment), so it is never written to disk, and GitHub SSH remotes are
rewritten to HTTPS because the container has no SSH key. A token from the app
needs the `repo` scope (the default the OAuth flow asks for).

## Build the images

CI builds them: `.github/workflows/images.yml` typechecks and tests, builds both
targets and runs `deploy/docker/smoke-test.sh` against them on every pull request
and push. On `main` (and `v*` tags) it pushes multi-arch (`linux/amd64`,
`linux/arm64`) images to the Google Artifact Registry repository named by
the `GCP_*` repository variables, tagged with the full commit SHA and
`latest` (plus the version for tags). Deploy a SHA tag to know exactly what runs.
A newer push cancels the run still going for an older commit on the same
branch, so `latest` is always the newest commit, and a commit pushed over before
its run finished has no SHA tag of its own.

The smoke test runs anywhere with Docker, so the published images can be checked
on another machine before deploying:

```sh
deploy/docker/smoke-test.sh $REG/autopilot-api:<sha> $REG/autopilot-worker:<sha>
```

CI authenticates to Google Cloud with workload identity federation
(`GCP_WORKLOAD_IDENTITY_PROVIDER`, `GCP_SERVICE_ACCOUNT`) and pushes to
`GCP_REGION`, `GCP_PROJECT_ID` and `GCP_REPOSITORY`. A fork without those
variables still runs every check; only the publish job fails.

To build by hand, use an Apple Silicon Mac (native arm64) or anywhere with
buildx, and push to any registry you can reach:

```sh
REG=registry.example.com/autopilot
SHA=$(git rev-parse --short HEAD)

docker buildx build -f deploy/docker/Dockerfile --target api --platform linux/arm64 \
  --build-arg AUTOPILOT_COMMIT=$SHA -t $REG/autopilot-api:latest -t $REG/autopilot-api:$SHA --push .
docker buildx build -f deploy/docker/Dockerfile --target worker --platform linux/arm64 \
  --build-arg AUTOPILOT_COMMIT=$SHA -t $REG/autopilot-worker:latest -t $REG/autopilot-worker:$SHA --push .
```

The harness CLIs sit in a layer that doesn't depend on the source, so code changes reuse it. Pass `--build-arg HARNESS_CLI_REFRESH=$(date -u +%F)` to re-resolve `latest` (CI does this daily). Pin harness versions with `--build-arg CLAUDE_CODE_VERSION=…`,
`CODEX_VERSION=…`, `OPENCODE_VERSION=…` (default `latest`). Add
`--platform linux/arm64,linux/amd64` for a multi-arch image. The API image
runs `autopilot-server`, which owns the port and starts the TypeScript API
behind it (`docs/server.md`), and serves only the API; run the native app against its URL. In-app updates
(`git pull`) do not apply to containers; update by pushing a new image and
redeploying.

## Deploy (one time)

1. **Pick and label the node.** Use an SSD-backed node: agents install
   dependencies and run tests, which is write-heavy work that wears out SD
   cards. From a manager:
   ```sh
   docker node update --label-add autopilot=true <node>
   ```
2. **Create the database** on your Postgres server, for example a `postgres`
   service on the same swarm:
   ```sh
   docker exec -it $(docker ps -q -f name=postgres_db) psql -U postgres \
     -c "CREATE ROLE autopilot LOGIN PASSWORD '<db password>';" \
     -c "CREATE DATABASE autopilot OWNER autopilot;"
   ```
3. **Generate tokens** (keep them in your password manager):
   ```sh
   openssl rand -base64 32 | tr -d '=+/'   # AUTOPILOT_API_TOKEN
   openssl rand -base64 32 | tr -d '=+/'   # AUTOPILOT_WORKER_TOKEN
   ```
4. **Create the stack** `autopilot` from
   `deploy/portainer/autopilot-stack.yml` with the variables in
   `deploy/portainer/autopilot.env.example` (in Portainer, or
   `docker stack deploy -c deploy/portainer/autopilot-stack.yml autopilot`
   with the variables in the environment). Both services must land on the
   labelled node.
5. **Expose it.**
   - LAN: `http://<any node>:3001`, the published ingress port, or a reverse
     proxy in front of `autopilot-api:3001`.
   - Anywhere: put it behind HTTPS (a reverse proxy with a certificate, or a
     tunnel such as Cloudflare Tunnel). Prefer that URL from outside your
     network: the token then travels over HTTPS.
6. **Log the harnesses in** (unless you set the env credentials):
   ```sh
   W=$(docker ps -q -f name=autopilot_autopilot-worker)
   docker exec -it $W claude            # then /login
   docker exec -it $W codex login --device-auth
   docker exec -it $W opencode auth login
   ```
   The runtime rescans every 45 s and advertises the harnesses that became
   ready.
7. **Check:** `curl https://<host>/api/health`, then open `https://<host>/`,
   sign in with the API token, and confirm the runtime `swarm-worker` is online.
   The API log should say `runtime rt_swarm shares this data directory`.

## Move an existing install to the server

`db:export-to-postgres` copies a local install's embedded database into the
server's Postgres and packs the files the server's API still reads from disk. Do this
before the stack's API has run against the new database, or pass
`--force-empty-target` to replace whatever it created.

What it does:

- Refuses to run while an API holds the data directory (`autopilot.lock`), and
  reads a private copy of `pgdata`, so the install is never written.
- Boots the target with the normal schema and migrations, refuses a target that
  already holds rows, then copies every table in foreign-key order in **one
  transaction**. An interrupted or failed export rolls back to an empty target;
  run it again. Primary keys, jsonb, timestamps (to the microsecond) and
  `events.seq` are kept; every sequence continues after both the highest copied
  value and the source sequence.
- Checks each table's row count and fingerprint against the source before
  committing, and again after the path rewrite.
- Rewrites paths under the local data directory to the target's (`/data`):
  `repos.mirror_path`, `repos.remote_url` (the demo project's seed),
  `runs.worktree_path`, `worktrees.path`, the `worktree` of `run.leased` events,
  and any other text column whose whole value sits under the data directory.
  Mentions in agent transcripts are reported and left as written.
- Flags paths outside the data directory that will not exist on the server:
  `repos.source_path` (your checkouts; the server seeds mirrors from
  `remote_url`), `repo_local_sources.path` (a checkout on someone's computer,
  read only by a worker on that computer), `harness_profiles.source_path` (local harness config dirs:
  re-create those profiles on the server) and `workstreams.external_path`
  (Conductor workspaces, display only).
- Skips the `*_legacy` tables. They are rollback archives whose rows were
  merged into `events` and `chat_turns` at upgrade, and nothing reads them.
- Writes a tarball with `attachments/`, `repos/` (without each mirror's
  `worktrees/` bookkeeping) and `seed/`, with mirror configs that named the old
  path rewritten. It leaves out `pgdata`, `worktrees/` (recreated from the
  mirrors' branches on the next turn), the `design/`, `planning/` and
  `breakouts/` scratch space, the desktop caches, and `install-id`: the server's
  API keeps its own id, which is what its runtimes check.

Steps:

1. **Stop the app** (quit the desktop app, stop `pnpm dev`). Wait for running
   turns to finish first: uncommitted worktree changes do not move, and the
   dry run lists any worktree that has them.
2. **Back up** `cp -Rp .data/pgdata .data/pgdata.pre-server`.
3. **Prepare the target.** Create the role and database (step 2 of *Deploy*).
   When Postgres is only on the `shared` overlay network, reach it from your
   computer through a relay on a manager, bound to the manager's loopback, and
   an SSH tunnel:
   ```sh
   ssh <manager> docker run --rm -d --name autopilot-pg-relay --network shared \
     -p 127.0.0.1:55432:5432 alpine/socat tcp-listen:5432,fork,reuseaddr tcp-connect:db:5432
   ssh -N -L 55432:127.0.0.1:55432 <manager>     # leave running during the export
   ```
   This needs `shared` to be attachable; if it is not, publish a port for the
   duration instead (`docker service update --publish-add 55432:5432 postgres_db`,
   and `--publish-rm 55432` afterwards). Stop the relay when done
   (`ssh <manager> docker stop autopilot-pg-relay`). Below, `$TARGET` is
   `postgres://autopilot:<db password>@127.0.0.1:55432/autopilot`.
4. **Dry run** and read the report (tables and counts, rewrites, flagged paths,
   file set, target emptiness):
   ```sh
   pnpm --filter @autopilot/api db:export-to-postgres --dry-run --to "$TARGET"
   ```
   `--from` defaults to `DATA_DIR`, else `<repo>/.data`. If the report warns
   that `repos.mirror_path` is outside the data directory, the install was moved
   once; pass the old location with `--source-prefix`.
5. **Export:**
   ```sh
   pnpm --filter @autopilot/api db:export-to-postgres --to "$TARGET" --files-out ~/autopilot-data.tgz
   ```
6. **Load the files** into the `autopilot_data` volume on the node labelled
   `autopilot=true` (the volume is local to that node, which need not be a
   manager). With the stack not yet deployed, or its API and worker scaled to
   0:
   ```sh
   scp ~/autopilot-data.tgz <autopilot node>:/tmp/
   ssh <autopilot node>
   docker volume create autopilot_autopilot_data   # no-op if the stack created it
   docker run --rm -v autopilot_autopilot_data:/data -v /tmp/autopilot-data.tgz:/in.tgz:ro alpine \
     sh -c 'tar xzf /in.tgz -C /data && chown 1000:1000 /data && chown -R 1000:1000 /data/attachments /data/repos /data/seed'
   ```
   The images run as `node` (uid 1000). The volume root must be theirs too: a
   volume populated before the stack first mounts it keeps `root` ownership, and
   the API then fails at boot with `EACCES … mkdir '/data/git-hooks'`.
   If the node has no `sftp-server`, `scp` fails; stream the file instead:
   `cat autopilot-data.tgz | ssh <node> 'cat > /path/autopilot-data.tgz'`.
7. **Deploy** the stack (or scale the services back to 1).
8. **Verify:** the API logs `reconciled N workstream projection(s)` with the
   local install's workstream count, `/api/snapshot` lists the same projects
   and workstreams, an attachment and a run diff open in the native app, and
   `select max(seq) from events` matches the export report. Keep the local
   `pgdata` backup until you have used the server for a while.

## Connect from a Mac

(A Windows PC joins as a runtime too: see [windows-runtime.md](windows-runtime.md).)

| Goal | Command |
|---|---|
| Native app against the server | `AUTOPILOT_API_URL=https://<host> AUTOPILOT_API_TOKEN=<token> pnpm native` |
| This Mac's worker enrolled remotely | `AUTOPILOT_REMOTE_URL=https://<host> AUTOPILOT_API_TOKEN=<token> AUTOPILOT_REMOTE_WORKER=1 pnpm dev` |
| Back to fully local | unset `AUTOPILOT_API_URL` / `AUTOPILOT_REMOTE_URL` |

**Other computers as the only workers.** Set `AUTOPILOT_WORKER_REPLICAS=0` in
the stack so the server runs only the control plane, and run `pnpm dev` in
remote mode on each computer.
Set `RUNTIME_ID` to the id a Mac already had (for example `rt_local` on the Mac
that used to host everything) to keep its runtime key, approval and profile
assignments after a move; a new id enrolls as pending and must be approved under
Settings → Pending approval. If another service already publishes port 3001 on
the swarm, set `AUTOPILOT_PORT` and use that port in the URLs.

- `pnpm native` attaches to the API at `AUTOPILOT_API_URL` and sends
  `AUTOPILOT_API_TOKEN` as a bearer token. There is no browser sign-in.
- In remote mode `pnpm dev` starts only this machine's worker when
  `AUTOPILOT_REMOTE_WORKER=1`; otherwise it prints the API and starts nothing.
- A Mac worker enrolls as `rt_<hostname>` (override with `RUNTIME_ID`) and
  takes workstream, PM, breakout and design turns in git mode, keeping its
  clones under `~/.autopilot/runtimes/<id>` (see *Workspace transports*).
- For `pnpm dev` the variables can live in the checkout's `.env`. A token in
  `.env` also switches a fully local `pnpm dev` to authenticated mode;
  `scripts/dev.mjs` passes it to the local worker.
- **A remote worker follows main by itself.** Every 10 minutes `pnpm dev`
  fetches main. When the checkout is a clean `main` that main has moved past,
  the worker finishes the runs it has in flight, takes the first idle moment to
  exit, and `pnpm dev` fast-forwards, rebuilds and starts it again
  (`scripts/worker-update.mjs`, `apps/worker/src/self_update.rs`). A checkout on
  another branch, with local commits or uncommitted changes is left alone, and
  a main that does not build is skipped. Settings → Computers shows each
  worker's commit and why it stays where it is. `AUTOPILOT_WORKER_AUTO_UPDATE=0`
  turns this off. `scripts/dev.mjs` itself is the version that was running at
  start; restart `pnpm dev` to pick up its own changes.

## Operations

- **Logs:** `docker service logs -f autopilot_autopilot-api` (or Portainer). `[server]` lines
  come from the Rust server, `[api]` lines from the TypeScript API behind it,
  and each response's `x-autopilot-served-by` header says which one answered.
- **Update:** push a new image and redeploy the stack with the image pulled
  again (`docker service update --image … --force`, or *Pull and redeploy* in
  Portainer). `stop-first` briefly stops the API; in-flight runs are marked
  stalled and can be retried.
- **Backups:** the database with the rest of your Postgres backups; the
  `autopilot_autopilot_data` volume (git mirrors, worktrees, attachments) with
  `docker run --rm -v autopilot_autopilot_data:/data -v $PWD:/out alpine tar czf /out/autopilot-data.tgz -C /data .`
  on the labelled node.
- **Rotate a token:** change it in the stack's environment and redeploy. A new API token signs
  out every session; a new worker token must also be given to every worker.
- **Move a local install here:** see *Move an existing install to the server*.
- **Idle connections:** Cloudflare drops idle streams after about 100 s. The
  native app's event stream and a remote worker reconnect on their own and
  resume from their cursor.

## Accounts on every computer

Connect an account once in the native app and every approved computer can use it. A computer only needs the harness CLI installed.

- **Codex, Grok:** Settings → Accounts → Add account → "Sign in with …". The app runs the vendor's own sign-in in a throwaway folder, encrypts the fresh login with the vault key and hands it to the broker, so one sign-in serves every computer. The folder is deleted afterwards. Codex opens its browser sign-in; Grok signs in with a device code (`grok login --device-auth`): the app opens x.ai's approval page and shows the code to confirm there, so it needs no browser on the machine that runs Grok. The sign-in is deliberately **separate** from the CLI's login on this Mac: the vendors rotate refresh tokens, and two refreshers sharing one token can get the login revoked.
- **Claude:** add a credential to a Claude profile. "Open Terminal: claude setup-token" prints a long-lived token to paste. Claude's own login is a refresh-token login, which the vault refuses.
- **CLIs:** Settings → Computers shows "Install {harness}" for each CLI an online, approved computer is missing that has an npm package (Claude Code, Codex, OpenCode) or a vendor installer script (Grok Build, `https://x.ai/cli/install.sh`). The worker runs `npm install -g` with the first npm on its PATH, or downloads the script and runs it with the user's environment only (no credentials), then re-registers.
- **Sign-in state:** a computer lists a harness as taking work only when it can run there: its CLI is signed in on that computer, or an account in Settings → Accounts covers it. One that is installed but signed in neither way is listed under "Installed, not signed in" with a "Sign in …" button, which opens Add account for that harness. Grok reports its own sign-in (`~/.grok/auth.json` or `XAI_API_KEY`); a harness that cannot tell (Claude keeps its login in the keychain) is treated as signed in.
- Set the project's **How runs pay** to subscription (Project → Harnesses) for runs to use a connected Codex or Grok account.

## Credential broker

Subscription-backed Codex and Grok runs use one broker inside the always-on API
process. It owns the only refresh token lineage per account, takes a durable
Postgres refresh lease, and mints short-lived access tokens for workers. Workers
still call the vendor directly; the broker is not an inference proxy.

Set `AUTOPILOT_BROKER_SECRET_KEY` to a 32-byte base64url value before the first
subscription run:

```sh
node -e "console.log(require('crypto').randomBytes(32).toString('base64url'))"
```

Keep it with the other secrets, outside Postgres. The native app seals the
install vault key to the broker's public key; the sealed envelope is stored in
the database, but only this secret opens it. Rotating the vault key re-seals it
automatically when the app performs the rotation.

The broker is a singleton in the API process, so keep the API at **one
replica**. Adding a second replica needs broker leader election first; the
always-on stack already uses `order: stop-first` for the in-memory worker hub.

Until a recorded live billing test exists for a harness, Settings labels its
subscription path **unverified** and the harness stays credit-backed. Record the
test only after confirming the vendor billed the run as subscription usage. The
crash/reuse test needs a disposable live account; no automated test can prove
vendor billing.

## Environment reference

| Variable | Where | Meaning |
|---|---|---|
| `AUTOPILOT_HOST` | API | bind address, default `127.0.0.1` |
| `AUTOPILOT_API_TOKEN` / `_FILE` | API, clients | operator token; enables auth |
| `AUTOPILOT_WORKER_TOKEN` / `_FILE` | API, `dev.mjs` | runtime enrollment secret; defaults to the API token |
| `AUTOPILOT_BROKER_SECRET_KEY` / `_FILE` | API | 32-byte base64url X25519 secret that opens the broker's sealed vault key; required for subscription Codex/Grok |
| `AUTOPILOT_API_URL` | API | base URL agents use for tool callbacks |
| `AUTOPILOT_COMMIT` | API image | commit shown by `/api/version` when there is no `.git` |
| `DATABASE_URL` | API | use Postgres instead of embedded PGlite |
| `CONTROL_URL`, `RUNTIME_ID`, `RUNTIME_NAME` | worker | where and as whom to enroll |
| `RUNTIME_TOKEN` / `RUNTIME_TOKEN_FILE` | worker | the worker token |
| `AUTOPILOT_MAX_CONCURRENT_RUNS` | worker | agents this runtime runs at once (default 4; the stack file sets 1). The limit set for the computer in Settings → Computers overrides it |
| `AUTOPILOT_WORKER_DATA_DIR` | worker | clones and scratch directories for git mode, and `worker.log` (everything the worker logs, timestamped; moved to `worker.log.1` at 10 MB) |
| `AUTOPILOT_WORKER_TRANSPORT=git` | worker | use git mode even when the API's data directory is visible |
| `AUTOPILOT_REMOTE_URL` | `pnpm dev` | start this machine's worker against a remote control plane |
| `AUTOPILOT_REMOTE_WORKER=1` | `pnpm dev` | enroll this machine's worker against a remote control plane |
| `AUTOPILOT_WORKER_AUTO_UPDATE=0` | `pnpm dev` | keep the remote worker on its current commit instead of following main |
