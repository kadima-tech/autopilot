# Project services

A project's work often needs supporting services, a database first of all.
Autopilot reads them from the project's own docker-compose file, committed in
its repository, and runs them for its workstreams: once per computer where
the service allows it, with each workstream given its own part of it.

Ticket: kadima-tech/autopilot#967. Code: `crates/contracts/src/project_services.rs`
(reading the file, the read model), `apps/worker/src/services` (running them),
`apps/server/src/domain/project_services.rs` (`GET /api/projects/{id}/services`),
`apps/native/plugins/projects/src/services.rs` (the Repositories tab's panel).

## The declaration is the compose file

The file is the project's regular compose file (`compose.yaml`,
`compose.yml`, `docker-compose.yaml` or `docker-compose.yml`, the names and
order `docker compose` uses) and keeps working unchanged with plain
`docker compose`. Everything Autopilot needs is in the same file, in one
extension key per service, which `docker compose` ignores (every `x-` key):

```yaml
services:
  db:
    image: postgres:17-alpine
    environment:
      POSTGRES_PASSWORD: dev
    ports: ["5432:5432"]
    volumes: ["pgdata:/var/lib/postgresql/data"]
    x-autopilot: true          # run it for workstreams, with the defaults
  search:
    image: getmeili/meilisearch:v1.11
    ports: ["7700"]
    x-autopilot:
      share: false             # a container per workstream
volumes:
  pgdata: {}
```

| Key | Default | Meaning |
| --- | --- | --- |
| `x-autopilot` | absent: not run | `true`, or a map of the keys below, runs the service for the project's workstreams; `false` or absent lists it as not run. |
| `share` | `true` for a database engine, else `false` | One container per computer with an assignment per workstream, or a container per workstream. |
| `engine` | read from the image (`postgres`, `postgis`, `pgvector`, `timescaledb`, `mysql`, `mariadb`) | Names the engine of a custom image, so it can be shared. |
| `env` | `DATABASE_URL` | The variable a run's connection URL is put in. |

The file's `image`, `environment` (with `${VAR}` interpolation from the `.env`
beside it), `ports`, `command`, `entrypoint` and named `volumes` are used as
`docker compose` would. A setting Autopilot cannot honour is shown as the
service's problem, never guessed: `share: true` on an image that is not a
database engine, a service with only `build:`, one that publishes no port.

## What runs where

- **Shared** (a database engine, the default): one container per project for
  each worker, on a Docker network of that worker and project
  (`autopilot-svc-<owner>-<project>`), reachable from other services of the
  project by its compose name. A worker never starts a service twice for one
  project: every start goes through the project's lock in the worker.
- **Whose it is**: the names of a container, its volumes and its network start
  with the first eight characters of the worker's owner id (see Lifecycle), so
  two workers with separate data directories that serve the same project on one
  computer never share, stop or write to each other's.
- **Assignment**: each workstream gets its own database and login in the
  shared container (`ap_<workstream>`), created when its first run starts.
  The database is closed to every other login (Postgres:
  `REVOKE ALL ON DATABASE … FROM PUBLIC`, the role has no superuser,
  createdb or createrole; MySQL/MariaDB: privileges on that database only),
  so two workstreams running at once cannot read or write each other's data.
- **Per workstream** (`share: false`): a container of the workstream's own,
  with volumes of its own.
- **The run's environment**: `<env>` (the connection URL, with the
  workstream's own credentials), and `<SERVICE>_HOST` / `<SERVICE>_PORT`
  for every service. Ports are published on the computer's loopback at a port
  Docker picks, never the file's fixed host port, so Autopilot's containers
  do not clash with a stack the user runs with `docker compose up`.
- **Admin login**: Autopilot replaces the file's admin password
  (`POSTGRES_PASSWORD`, `MYSQL_ROOT_PASSWORD`, …) with one it generates, and
  drops settings that would let anyone in (`POSTGRES_HOST_AUTH_METHOD`,
  `MYSQL_ALLOW_EMPTY_PASSWORD`). No run gets it.

## Runs on a made device

A device that a computer made (a container or virtual machine, see
`docs/server.md`) runs no Docker of its own. The computer that made it runs the
services, as for its own runs, and the device reaches them over the link the two
already have, so it works the same for Docker, Apple's `container` and Tart:

1. The worker in the device reads the compose file from the run's checkout and
   sends it to its host (`Ask::Services` in `apps/worker/src/devices/link.rs`).
2. The host checks that the control plane made the device for that workstream
   and project (`serves` in `devices.made`), so a device cannot ask for another
   workstream's database. Then it starts the services and answers with the
   variables and ports.
3. The worker in the device listens on the same ports of the device's own
   loopback and carries each connection to the host (`Ask::Service`). A device
   reaches only the services that run for it, by name, and no other port of its
   host.
4. The host holds the services for as long as the device keeps the request
   open. The end of the run, of the device or of the link ends it. When the link
   comes back during a run, the device asks again and the ports stay the same.

## Lifecycle

- A run holds the containers it uses. A container no run holds is stopped
  after `IDLE_STOP_SECONDS` (60 s, so back-to-back runs reuse it); its data
  volume stays, so the workstream's next run finds its data.
- A workstream that ends (merged, archived or discarded) loses its
  assignments: the control plane sends `services.release` to every approved
  computer that takes leases, and on connect for workstreams that ended while
  it was away. The worker drops the database and login (starting the
  container for that if it is stopped) and removes the workstream's own
  containers and their volumes.
- A worker that starts or stops stops every service container it left
  running; none is held by a run then. It knows its own by the label
  `autopilot.services.owner`, a random id kept in `owner-id` in the worker's
  data directory, so workers with separate data directories leave each
  other's containers running. A container made before that label existed is
  left alone at start and stop, and the worker's log names it; it still stops
  when its last run ends.

## Containers from before names had an owner

An older worker named a container and its volumes by project and service alone,
so two workers on one computer shared them. The first run that needs such a
service gives the worker a container of its own with a copy of the data
(`apps/worker/src/services/takeover.rs`):

1. `services.json` says which container held this worker's data, and with which
   admin password. The new container is made with the same image, and every
   volume is copied, also one the compose file does not name.
2. While the copy runs, the old container is paused if it was running, and goes
   on afterwards. When it starts, stops or goes on in between, the copy is
   thrown away and made again.
3. Until the copy is finished it is listed under `copies` in `services.json`,
   and nothing runs on it. A worker that was killed halfway unpauses the old
   container at its next start and copies again at the next run.
4. The old container and its volumes are never changed or removed. The worker's
   log names them, and `MAINTENANCE.md` says how to delete them.

A copy that fails fails the service for that run, never with an empty database.
An old container that the worker has no record of is left alone and named in
the log. A container or volume with the new name but no record is never
replaced. The same copy is made when a worker's `owner-id` was lost.

## Docker is a requirement, and it is checked

Every computer that takes workstreams needs working Docker for a project
whose compose file declares services. The worker checks it at start and on
every rescan (`apps/worker/src/services/check.rs`) and reports
`capabilities.docker` (`DockerCheck`): the `docker` command is installed,
the engine answers `docker info`, and a throwaway `busybox` container's port
published on `127.0.0.1` answers the worker, as a run reaches a service. The
container probe's verdict is reused for ten minutes (two after a failure);
the engine is asked every time. A failure carries what to do about it.

The probe's container (`autopilot-docker-check-<owner>-<process>`) is removed
when the check ends, and a worker that is asked to stop waits up to ten
seconds for that. After a kill, the container stops and goes by itself within
five minutes, unless it was cut off before it started, which Docker never
cleans up. So every check first removes what earlier ones left: this worker's
own, and any other's that is older than ten minutes.

- **Leasing:** dispatch does not lease a run with a repository of such a
  project to a computer whose check failed, or whose worker reports none
  (`docker_readiness`). For a made device the check of the computer that made
  it counts, and that computer's worker must be able to run services for its
  devices (`deviceServices`). When no connected computer has working Docker, the
  run waits and says why, naming the computer and its fix. Projects without
  services, and runs with no repository, are leased as before.
- **Shown:** the project's Services panel lists each approved computer as
  Docker ready or not ready, with the fix (`ProjectServicesView.computers`).
  The PM's context carries the same list (`computers`) and whether the
  project declares services; discovery sees it in `investigate targets` and
  the control plane's `runtimes` read.

## Failure never falls back

If a service cannot start (Docker missing or not running, the image cannot be
pulled, the container does not answer within two minutes), the run's
progress says so, the agent's instructions say which service failed and why,
and the service's variable is set to a URL whose host never resolves
(`service-unavailable.invalid`, RFC 2606). It is set rather than left out, so
a `DATABASE_URL` from the worker's own environment (the user's real database)
never reaches the run. The app shows the service as failed with the reason.

## What is stored where, and why

| What | Where | Why not in the repository |
| --- | --- | --- |
| Which services run, shared or not, the engine, the variable | The compose file (`x-autopilot`) | It is the repository's: reviewed and versioned with the code that needs it. |
| Generated passwords (admin, each assignment), which containers and volumes Autopilot made, and which copies are unfinished | The worker's `services.json` in its data directory, mode 0600, on the computer that made them | Secrets, and they exist only on that computer's containers; committing them would publish them. |
| Each service's state, containers and the workstreams holding an assignment | Control plane, `project_service_reports` (one row per project and computer) | Live runtime state that changes with every run; the app needs it while the computer is away. |

The control plane never sees a credential: the worker's report carries names
and states only. Every generated password is redacted from the run's events,
logs and errors (the run's redactor, and `scrub` on what Docker or the
database client print), and values reach `docker` through its environment
(`-e NAME` without a value), never its arguments.

## Not included

Remote or cloud hosting, production deployment, scheduling across computers
(each computer runs its own containers for the runs it takes), a new sandbox
technology, per-profile isolation (#250), `build:`-only services, bind mounts
(a path from one workstream's checkout is not mounted into a shared
container), and sharing engines other than Postgres and MySQL/MariaDB.
