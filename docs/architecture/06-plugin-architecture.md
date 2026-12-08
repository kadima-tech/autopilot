# Plugin architecture

Autopilot is a small fixed core with everything else contributed by plugins.
The core is the harness foundation, the API and worker, the run-anywhere
runtime, the native rendering engine and the plugin inputs and outputs
described here. Views, tabs, panels, harnesses, agents, tools and integrations
are meant to be plugins; the screens the app ships with are the default set.

This document describes what is built and what is planned. The "Status" table
at the end says which is which.

## Decisions

- **Plugin views are native Rust (GPUI) components** with the full power of
  the rendering engine. There are no web views and no restricted UI kit. A
  plugin's client code is therefore installed on each computer.
- **The control plane owns the configuration.** Which plugins are installed
  and how their contributions are laid out is stored by the API, so every
  client on a control plane opens with the same setup. A computer that lacks
  the code for an installed plugin shows a notice in that view's place.
- **Installed server-side plugin code is isolated.** Each installed plugin
  gets its own process and its own storage; it never reaches core tables or
  secrets. Built-in plugins (code in this repository) are trusted and run in
  the API and worker processes through the same plugin interface.
- What a view remembers about *this window* (the selected workstream, the open
  tab) stays in the local state file. Only plugins and layout are shared.

## Model

| Term | Meaning |
|---|---|
| Plugin | A unit with a manifest: id (`autopilot.planning`), version, source (`builtin` or `git` url + rev), permissions, and the contributions it provides. |
| Contribution | One thing a plugin provides, named `<plugin id>/<contribution id>`, with a kind: `view`, `node`, `tab`, `panel`, `widgets`, `command`, `status`, `settings`. |
| Layout | The server-owned arrangement: the ordered views (each a route id, a contribution, a placement and an optional shortcut), the default view, the contributions filling each slot, and which view receives each intent. |
| View id | The route id a layout gives a view (`autopilot://planning`). It is stable when the contribution behind it is swapped. |
| Slot | A named place a view offers for other contributions, such as the Engineering detail's tabs (`autopilot.engineering/detail`). |
| Intent | A named request from one view to another (`workstream.open`, `task.open`). The layout maps each intent to the view that handles it, so a replacement view is a drop-in. |

Swapping the Planning view for another is one change to the layout: the
`planning` view's `contribution`. Navigation, shortcuts, the View menu and
every "open this task" link follow, because none of them names a view type.

## The shape of a plugin

A plugin is a manifest plus up to two pieces of code. The manifest is the only
part every side reads; the schema is `PluginManifest` in
`packages/contracts/src/workspace.ts`.

```json
{
  "manifestVersion": 1,
  "id": "acme.kanban",
  "name": "Kanban",
  "version": "0.3.0",
  "description": "A card board for planning tasks.",
  "source": { "kind": "git", "url": "https://example.com/acme/kanban.git", "rev": "v0.3.0" },
  "requires": ["autopilot.planning"],
  "permissions": ["tasks:read"],
  "client": { "crate": "acme-kanban", "path": "native", "sdk": 1 },
  "server": { "entry": "server/index.ts", "api": 1 },
  "contributes": [
    { "id": "view", "kind": "view", "title": "Kanban", "handles": ["task.open"] },
    { "id": "cards", "kind": "tab", "title": "Cards", "slot": "autopilot.planning/tabs" },
    { "id": "focus", "kind": "command", "title": "Focus the board", "group": "View", "slot": "autopilot/palette" },
    { "id": "widgets", "kind": "widgets", "title": "Card widgets", "slot": "autopilot.planning/chat" }
  ]
}
```

| Field | Meaning |
|---|---|
| `manifestVersion` | The manifest format. Absent means 1. |
| `id`, `name`, `version`, `description` | Identity. The id namespaces everything the plugin contributes. |
| `source` | Where the code comes from: `builtin`, `git` with a url and revision, or `path` for a folder on the control plane while developing. |
| `requires` | Plugins that must be enabled for this one to be in effect, such as the owner of a slot it fills. |
| `permissions` | What the plugin asks to be allowed to do, as `<area>:<action>` names. `tasks:write` is needed to provide a tracker. `worker:execute` is needed to have worker code, and is the one permission the person installing must approve by name: asking for it is not enough. |
| `client` | The native half: the Rust crate that implements `autopilot_plugin::Plugin`, where it is in the source, and the SDK version it was written against. |
| `server` | The control-plane half: its entry module and the server plugin API version it was written for. |
| `worker` | The worker half of an installed plugin: its entry module and the worker plugin API version it was written for. The Rust worker does not load these yet (see Harness plugins); a built-in harness's worker half is a Rust crate and its manifest has no `worker` entry. |
| `contributes` | What the plugin provides. Each entry has an `id`, a `kind`, a `title`, and for most kinds the `slot` it fills. |

### Contribution kinds

| Kind | What it is | Where it goes |
|---|---|---|
| `view` | A top-level view. `handles` lists the intents it receives. | A layout view. |
| `node` | An agent container a project can opt into. It does not appear in a workflow until the project lists it. `view` is the view it opens. The chat it runs, the events it subscribes to and emits, and the capability it provides are the workflow event contract (`packages/contracts/src/workflow-events.ts`). Two plugins may provide the same capability. `subscribes` is the actions it accepts as input: the workflow canvas only links a node with an action it accepts. `options` declares its settings (`toggle`, `number` or `choice`, each with a default); a project's values are stored on the workflow node as `config` and reach the container's workflow handlers as `delivery.config`. | A project's workflow, when that project lists the container. |
| `tab` | A tab or section inside a view. | A view's tab slot, such as `autopilot.planning/tabs` or `autopilot.settings/sections`. A view's own tabs are listed first, then other plugins'. |
| `command` | A palette entry. `group` is its type column. | The host's `autopilot/palette` slot. |
| `widgets` | Chat widgets, added to a chat's own set; a widget of the same kind replaces the built-in one. | A chat slot: `autopilot.engineering/chat`, `autopilot.planning/chat`, `autopilot.design/chat`. |
| `panel` | A view about one thing, drawn inside another view. It shows while its plugin is on; the layout can order it but does not have to list it. | A slot a view offers for panels. Today: `autopilot.projects/integrations`, a tracker's connection in a project's Integrations tab. |
| `status`, `settings` | Reserved names with no host support yet. | — |

On the client a plugin registers the code for each contribution through
`Registrar` (`view`, `tab`, `command`, `widgets`), using the same ids as the
manifest. The manifest decides what exists and what it is called; the layout
decides where it shows; the registry supplies the code.

### Staying extendable

The rule is that a plugin written today keeps working, and a plugin written
for a later Autopilot still installs on an older one with the parts that
older one supports. Each of these is tested.

- **Unknown fields are kept.** Every object in a manifest and in the layout is
  parsed loosely: a field this build does not know is stored and served as
  written. A later version can add a field, or a whole section, without a
  migration and without an older control plane stripping it. The native
  client keeps unknown layout fields too, so saving a layout from an older app
  does not remove them.
- **Unknown kinds are kept and ignored.** `kind` is a name, not a closed list.
  A contribution of a kind this build does not know is stored, never placed,
  and causes no error. The same holds for an unknown `source` kind or view
  `placement`.
- **Only a newer manifest format is refused.** Installing a manifest whose
  `manifestVersion` is above this build's fails with a message that says to
  update. Additions never bump the version; it is for a change an older build
  would misread.
- **Host-owned services are data, not types.** Voice mode lives in the host.
  A view reads it from `Workspace::voice` and changes it with
  `HostRequest::Voice`; an intent may carry a `highlight` argument naming
  what the view should draw attention to, which a view is free to ignore.
- **The SDK only grows.** A new kind of contribution is a new `Registrar`
  method, which existing plugins do not call. A new hook on `View` has a
  default. What the host hands a plugin and what a plugin sends back are
  `#[non_exhaustive]`, so a field or request can be added. Intents are names
  with JSON arguments, so a new one needs no SDK change, and a view ignores
  ones it does not know. `SDK_VERSION` counts only changes that cannot be made
  that way; a manifest's `client.sdk` states which one it was written for.
- **Unsupported is a state, not a failure.** A plugin whose requirement is
  off is out of effect. A contribution with no code on this computer shows a
  notice (a view) or is left out (a tab, command or widget set).

## Control plane

- `packages/contracts/src/workspace.ts`: the manifest and layout schemas and
  `resolveLayout`, which drops whatever a disabled or uninstalled plugin
  provides and falls back to the default views when none is left.
- `packages/contracts/src/workspace.defaults.json`: the built-in plugins and
  the default layout, declared once. The native client reads the same file.
- Tables `plugins` and `workspace_layouts`. Built-in manifests come from the
  contracts package, so an upgrade changes them without a migration; their
  row only records whether they are enabled. A null layout means "follow the
  default".
- `GET /api/workspace` returns `{ plugins, layout, resolved, revision }`.
- A plugin is in effect when it is enabled and everything it `requires` is in
  effect too (`activePlugins`).
- Writes go through `/api/commands` like every other write: `plugin.install`,
  `plugin.enable`, `plugin.disable`, `plugin.uninstall`, `layout.save` (with
  an optional `revision` that refuses a stale edit) and `layout.reset`. Each
  bumps the revision and emits `{ kind: "workspace" }` on the stream, and
  open clients re-read.

## Server plugins

`server.runtime` says where a plugin's server half runs. `node`, the
default, is a module (`server.entry`) the plugin host loads. `native` is code
compiled into the Rust server and has no entry; only a built-in plugin can be
native (`manifest_problem` refuses one from any other source). The built-in
plugins are moving to `native` one by one (the harness plugins, the CI
responder, discovery, technical debt and review so far), and the Node host leaves a native one out (`builtins.ts`).
A native plugin with handlers implements `NativePlugin`
(`apps/server/src/plugins/native.rs`): the workflow events it subscribes to,
the node containers whose finished turns it handles, its agent tools and what
it adds to agents' instructions, which a reload puts in effect, and the
handlers the plugin host calls instead of the Node host. Its storage is the
same `plugin_storage` rows a Node plugin's `host.storage` writes
(`NativeStorage`).
A plugin step's turn is queued on the harness `node_turn_harness`
(`domain/task_worker.rs`) picks for its node. Its routes, timers and listeners are the server's own
(the CI responder's `POST /api/hooks/ci`, its backup poll and its
branch-failure listener, in `apps/server/src/plugins/ci_responder.rs`), each
doing nothing while the plugin is disabled.

### Signals: the user's actions

A user action is recorded as a *signal* where it happens
(`apps/server/src/domain/signals.rs`): `signal.pr.merged` and
`signal.pr.closed` when a forge reading first says so (in the event store,
whoever merged or closed it), `signal.ticket.moved` when a ticket changes
column, and `signal.design.approved` when a proposal is handed to engineering.
Signals are rows in `signals`, so each is delivered once and survives a
restart. The dispatcher hands each one to two kinds of subscriber:

- **Workstream types.** The workstream the action happened to (the subject)
  and the step workstreams whose node turns judge it (attached) each react as
  their kind says in one table, `signals::reaction`: work is archived when its
  change request merges or closes, a review is cancelled because a merged or
  closed change needs no review, and tech debt keeps working after a merge.
  A kind's reaction to anything the table does not name is to ignore it, so
  running and unmerged work is never stopped by a signal. A merged change's
  own workstream is archived by the projector in the transaction that records
  the merge, as its type's reaction says, so it never shows in Needs Action
  in between. A live run, unpushed commits or a restore after the merge keep
  it listed.
- **Plugins.** A plugin subscribes to a signal the way it subscribes to a
  workflow event: a handler for the signal's name on one of its node
  containers (`host.workflow.handle`, `Registrar::workflow`,
  `NativePlugin::workflow`). It is called for every project whose workflow
  has that node, with no link needed, and with `delivery.signal` set.

At boot, finished work an older server left in the live list (a merge it
observed but did not archive, and a review still waiting on it) is archived
and cancelled the same way, without telling plugins again.

A Node plugin's `server.entry` module default-exports an object with
`setup(host)`. `setup` registers what the plugin provides, one method per
extension point, and is run again whenever the plugins in effect change, so
everything a disabled plugin provided is gone. The interface is
`packages/plugin-api`; the host is the Rust server
(`apps/server/src/plugin_host`, "The plugin host" in `docs/server.md`), which
runs the built-in plugins in one Node process
(`apps/plugin-host/src/plugins/host-process.ts`). An installed plugin's server
half is instead a WebAssembly component written against the Rust SDK
(`crates/plugin-sdk`, the WIT world `autopilot:plugin@2.0.0`), run in a
process of its own by `autopilot-plugin-runner` (`apps/plugin-runner`).

**Two trust levels, one interface.**

| | Built-in plugin | Installed plugin |
|---|---|---|
| Where its code is | This repository, `plugins/<name>/` | Fetched by the control plane from its source |
| Where `setup` and its handlers run | In the built-in host, one Node process for all of them | A fresh WebAssembly instance per call, in a runner process of its own |
| What it can reach | The database, the environment and the network, as the built-in host can | Its own stored data, its log, the host calls below, and HTTP to the hosts its manifest lists |

**What an installed plugin cannot do** (enforced by the WebAssembly sandbox
and how the runner is started, and tested in
`apps/plugin-runner/tests/runner.rs`): read or write any file, see an
environment variable or argument, start a process, or open a socket. Its
only network access is outgoing HTTP to the hosts in its manifest's
`server.network`, which needs the `network:fetch` permission; any other
request is refused. The runner is started with an empty environment, so it
never holds the operator or worker token. A call has a deadline (55 seconds,
14 for `setup`) and the instance 256 MiB of memory; one that exceeds either
is stopped, and every call starts from a fresh instance.

A plugin that fails to start is reported as failed in the served
configuration and does not affect the others. One that crashes or does not
answer in time fails that call and is started again for the next.

**Storage.** `host.storage` is JSON values in named collections, in the
table `plugin_storage`, always bound to the calling plugin's id by the host.
A plugin is never given SQL: PGlite is a single connection and a database
role can be reset by any statement, so a per-plugin role would not be a real
boundary. Uninstalling a plugin deletes its data.

**Sources.** `git` (a repository and a revision, fetched without the control
plane's environment or credential helpers, so it must be readable without
credentials) and `path` (a folder on the control plane's own disk, for
developing a plugin). The manifest is read from `autopilot-plugin.json` at
the source's root. An installed plugin's entry must be plain JavaScript with
no dependencies outside its folder; `@autopilot/plugin-api` is types only.

**Built-in plugins.** Each folder under `plugins/` is one: `plugin.json`
(the manifest), `server.ts` (its `setup`) and its code. Their `setup`
receives a `TrustedHost` (`apps/plugin-host/src/plugins/trusted.ts`): the plain host
plus the extension points and core services only trusted code is given
(the database, the event bus). The control plane's own code does
not import a plugin; it reaches what a plugin provides through a registry,
and a built-in plugin turned off is gone from every registry. HTTP routes
are its separate `routes` export, not part of `setup`: Fastify cannot add a
route once the server listens, so every built-in plugin's routes are
registered at start, whether it is on or not, and answer 404 while it is
off. A plugin turned on later, or one whose `setup` failed at start, still
has its routes.

| Plugin | Provides |
|---|---|
| `plugins/linear` | The Linear tracker and the `read`, `comment` and `write` agent tools, native in the server (`apps/server/src/plugins/linear.rs`; the sync in `linear/sync.rs`) |
| `plugins/github` | The GitHub Issues tracker, the GitHub forge, the GitHub account and OAuth routes, and bug reports filed as GitHub issues, native in the server (`apps/server/src/plugins/github.rs`; the tracker in `github/tracker.rs` and `github/sync.rs`, the routes in `src/routes/github.rs`) |
| `plugins/gitlab` | The GitLab forge, native in the server (`apps/server/src/plugins/gitlab.rs`): merge requests, comparisons and GitLab CI over the REST API, with the token from `GITLAB_TOKEN`/`GL_TOKEN` or `glab` |
| `plugins/harness-claude`, `-codex`, `-opencode`, `-antigravity`, `-grok`, `-dsh` | One harness each: its definition, the worker module that runs it, its adapter and its own helpers |
| `plugins/harness-detect` | The coding agents that are recognised on a computer but not driven |
| `plugins/canvas` | The design canvas (`autopilot.canvas`), native in the server: one document per project in its own storage (the model in `crates/contracts/src/canvas.rs`, the store and tools in `apps/server/src/plugins/canvas.rs`), its routes (`/api/canvas/:projectId…`, `apps/server/src/routes/canvas.rs`), the `read`, `apply` and `capture` tools the canvas agent works with, and the design agent's instructions. Its client half is `apps/native/plugins/canvas`, the Canvas view, which is off the default layout and added (or swapped for Design) in Settings → Layout |

**Extension points so far.**

- **Tools.** `host.tools.register({ id, name, description, usage,
  permission, parameters, roles, handler })`. The tool joins the tool library
  under the key `<plugin>.<id>`, granted to the roles it asks for the first
  time it is seen; after that the library row is the operator's, so a
  revoked grant stays revoked. A run that holds the grant is told the tool's
  `usage` and calls it with `autopilot tool <key> '<json>'`, which posts to
  `POST /api/agent/tools/call/<key>` with the run's own token. The route
  checks the lease's live grant before the handler runs.
- **Trackers.** A tracker keeps a project's board in step with a ticket
  service. Everything the control plane does with one (validating a
  connection, syncing, claiming a ticket before work starts, wording a pull
  request's closing line, naming a branch after a ticket) goes through
  `TrackerDriver` (`apps/plugin-host/src/domain/trackers.ts`), never a tracker's
  name.
  - A built-in plugin registers a full `TrackerDriver`, which reads and
    writes the board itself.
  - An installed plugin registers `host.trackers.register({ id, label,
    list })` and must ask for the `tasks:write` permission. It only lists
    tickets; the control plane imports them (a card per ticket, refreshed on
    each sync, never deleted) and treats the answer as data. It receives the
    project connection's own settings, including the credential entered for
    it. Such a tracker imports only: it does not claim tickets or push board
    changes back.
- **Forges** (built-in plugins only, because a forge pushes with local git).
  `host.forges.register(provider)`, with `remoteHostsContaining` (host
  substrings, data so the Rust server resolves remotes the same way)
  deciding which remotes are its own. The platform's `local` forge is the fallback when no
  forge claims a remote.
- **Harnesses.** See the next section.
- **Agents.** `host.agents.extend({ role, instructions })` adds to what an
  existing agent is told: `engineering` (a workstream's runs), `pm` or
  `breakout` (planning). The text is bounded, travels on the lease
  (`LeaseChat.instructions`) and is placed in the prompt after the platform's
  own rules and before the plugin tools, so a run without plugins gets the
  prompt it always got. To give an agent a tool, register the tool with
  that role. An installed plugin must ask for the `agents:extend`
  permission, shown where it is installed, because the text reaches every
  run in that role. The design and supervisor agents are not extendable
  yet, and a plugin cannot define an agent of its own.

**What a plugin provides, by name.** The served plugin list says which
trackers each plugin's server half registered (`provides.trackers`), so a
client can offer a connection for a tracker without knowing it.

## Harness plugins

A harness has two halves. Its **definition** (`HarnessDefinition`, in
`packages/contracts/src/harnesses/types.ts`) is data: its name, how to detect
it, its settings, its sign-in methods, where it keeps its config. A built-in
harness keeps it in `plugins/harness-*/definition.json`, which the server
compiles in and registers (the harness plugins' server half is native) and
the worker half compiles in too. Its **worker half** is a Rust
crate, `apps/worker/plugins/harness-*`, implementing `WorkerHarness`
(`apps/worker/kit`): the adapter that drives one run, and optionally its
account, usage and model probes and a helper command its CLI can call back
(`autopilot-worker harness-helper <id>`).

`packages/contracts/src/harnesses` holds no harness. It is a registry
(`HARNESS_DEFINITIONS`, replaced in place by `setHarnessDefinitions`) and the
tables derived from it are functions, so they follow the plugins in effect.
The control plane fills it with the harnesses the plugins in effect define: a
built-in plugin's `definition.json`, an installed plugin's
`host.harnesses.define`;
the worker fills the Rust registry (`harnesses::set_harness_definitions`) and
its module map from the harness crates listed in
`apps/worker/src/registry.rs`. `scripted` is not a plugin: it is the
platform's own test double.

**A harness is offered only when it has a configured account.** A harness's
definition declares how an account for it is added (`credentials`: a vault
token or key, or a broker subscription), and an account added that way is
the only thing a run uses (`isConfiguredAccount`,
`packages/contracts/src/accounts.ts`). The control plane routes only to
harnesses that have one (`harnessAvailability`), every run resolves to one
(`resolveHarnessAccount`: the one named, the project's, else the harness's
first), and clients list only those. What a worker finds on its computer is
served separately as `HarnessView.found`: candidates to set up, never run on.

**Which harnesses are offered is the control plane's decision.** A worker
loads every built-in harness plugin it has and reports what it finds. The
control plane cuts every report down to the harnesses its plugins in effect
define wherever it reads one (`offeredCapabilities`,
`apps/plugin-host/src/domain/runtime-capabilities.ts`), so turning a harness plugin
off removes it from the catalog, from routing and from lease dispatch without
the worker restarting, and turning it on again needs no new report.

**A harness from an installed plugin** (`examples/plugins/echo-harness`) is
accepted and packaged by the control plane as below, but the Rust worker does
not load JavaScript worker code: it logs the `plugins.update` once and runs
only its built-in harnesses. Running third-party harness code on a worker is
open again; the control plane side is unchanged until the API port decides it.

1. Its manifest has a `worker` entry and asks for `worker:execute`. Installing
   it is refused unless the install approves that permission by name
   (`plugin.install` with `approve: ["worker:execute"]`; a checkbox in
   Settings → Plugins).
2. Its server half, isolated like any installed plugin's, calls
   `host.harnesses?.define(definition)`. The definition is data; the control
   plane checks it and sets its adapter to the harness's own id.
3. The control plane sends the plugin's folder (bounded in size) to every
   **approved** worker, after its hello and whenever the plugins in effect
   change (`plugins.update` in the worker protocol). A worker that is not
   approved is sent no plugin code.
4. The worker writes the folder under its data directory, loads the worker
   entry in its own process and registers the definition and module. A
   plugin that fails to load, or whose harness clashes with one already
   provided, is left out and logged; the others are unaffected.

That worker code is **not isolated**: it runs in the worker process with
everything a worker can reach (its files, its environment, the credentials
of a run). That is what running a harness requires, and it is why the
approval is separate and explicit. The plugin's server half stays isolated.

Rules that tests enforce (`packages/contracts/src/harnesses.test.ts`): shared
code (`packages/contracts`, `packages/plugin-api`, `apps/plugin-host`, the worker's
`src` and `kit`, the native app) names no harness, a harness plugin (either
half) names no other harness, and no other plugin names one.

## Native client

`apps/native/plugin` (`autopilot-plugin`) is the seam:

- `Plugin` registers contributions into a `Registry`, scoped to its id.
- `View` is what the host holds for each view: its element, the stream
  messages, its saved state, the intents it handles, and what it reports to
  the status bar, the top bar and bug reports.
- `ViewContext` is what a view is created with: the API client, the link
  handler, the shared `Workspace` entity (projects, workstreams, runtimes,
  harnesses, providers, scope and the configuration), the window's focus, its
  saved state and a `Host` handle.
- `Host` queues `HostRequest`s (an intent, a scope change, "my state changed",
  "re-read the snapshot") that the host runs on its own turn.

Each built-in view is its own crate under `apps/native/plugins/`. They do not
depend on one another: what two of them need lives in `autopilot-kit`.
`host::plugins()` in the app crate is the one list of plugins compiled into a
build: the built-in ones, then the installed ones a build for this computer
passes to `autopilot_engineering::run`.

### Installing a plugin's client code on a computer

A plugin's client half is a Rust crate compiled into the app, so it is built
on each computer that wants it. The control plane only says the plugin is
installed and where its code is.

1. **The crate.** The manifest's `client` names the crate and where it is in
   the source. The crate depends on `autopilot-plugin` by version, as if it
   were published (`autopilot-plugin = "0.1"`), and on the same GPUI as the
   app, and exposes `pub fn plugin() -> Box<dyn autopilot_plugin::Plugin>`.
   `examples/plugins/hello/client` is one.
2. **Approval, per computer.** Building a plugin runs its code on this
   computer, so nothing is fetched or built because the control plane lists
   it. Settings → Plugins shows **Install on this computer** beside a plugin
   whose code this build lacks; `pnpm native:plugins approve <id>` does the
   same from a terminal. The approval is for that plugin from that source at
   that revision (`autopilot_shared::local_plugins`), kept in
   `<support folder>/plugins/approved.json` (the app's support folder), so a plugin that
   moves to other code is asked about again.
3. **The build.** `scripts/plugins.mjs sync` reads the control plane's plugin
   list, fetches each approved plugin's source (a `git` source into the
   support folder; a `path` source is used in place when this is the control
   plane's computer), refuses one written for a newer SDK, and writes a small
   crate in the support folder that depends on the app's library and each
   plugin's crate and calls `run` with them. A `[patch.crates-io]` entry
   points the plugin's `autopilot-*` dependencies at this checkout. Nothing
   tracked changes, and the build shares the app's target directory.
4. **The launcher.** `pnpm native` runs the sync once the control plane
   answers and builds that crate instead of the plain app when there is
   something to build in. If that build fails it starts the app without the
   plugins. Started this way, the app exits with a dedicated code after
   **Install on this computer** and the launcher rebuilds and starts it
   again; started any other way, the approval is kept and the app says to
   start it with `pnpm native`.

A view exposes its tabs as a slot (`<plugin>/<slot>`); the layout lists which
of them show and in what order, and a layout that lists none shows them all.

A view can also offer a slot for **panels**. A plugin registers one with
`registrar.panel(id, factory)`; the factory receives the `ViewContext` and a
`PanelSubject` (the project, in a project's slots) and reads the thing
itself from the `Workspace`. The Projects view's Integrations tab is the
first: for each tracker the plugins in effect provide it shows that plugin's
panel, or the generic one from `autopilot_kit::tracker_panel`, which also
holds what every connection panel shares (the write and its outcome, sync,
remove with its confirmation, the sync toggles).

The host window (`apps/native/engineering/src/host`) owns only what views
share: the API client, snapshot and stream, project tabs, top and status bars,
overlays and the state file. It looks a view up in the registry by the
contribution the layout names, forwards every stream message to the views it
has created, saves each view's state under its view id, and routes intents.
The View menu and the view shortcuts are built from the layout and rebuilt
when it changes. The views toggle lists the selected tab's views: a project's
sub-views come from its stored workflow, whose nodes name contributions, and
All Projects offers the views the layout routes `project.close` and
`workstream.open` to (see `03-native-surfaces.md`).

The layout last served is cached in the state file, so a window opens on the
user's setup before the control plane answers, and the built-in defaults stand
in on a first launch.

## Status

| Piece | State |
|---|---|
| Workspace configuration in the API (schemas, tables, commands, read, stream hint) | Built |
| Plugin SDK crate, registry, host split from the Engineering view | Built |
| The five built-in screens as plugins; navigation, menus and shortcuts from the layout | Built |
| Notice for a view whose plugin has no code on this computer | Built |
| Tab slots: each view's own tabs (Engineering detail, Planning, Design, project page, Settings sections) are ordered and hidden by the layout | Built |
| A plugin contributing a tab into another view's slot, a command into the palette, or chat widgets into a chat | Built. A widget set is read when a chat is opened, so a layout change reaches open chats on their next open. |
| One crate per built-in plugin (`apps/native/plugins/*`), sharing only `autopilot-kit`; the host in the app crate | Built |
| The manifest shape and its compatibility rules | Built |
| Settings → Layout and Settings → Plugins (the Workspace plugin, itself contributed into Settings' section slot) | Built: reorder, add, remove and swap views; choose the first view; show, hide and reorder tabs and commands; turn plugins on and off; install from a pasted manifest; uninstall |
| `panel` contributions | Built for a project's Integrations tab |
| `status` and `settings` contributions | Not built |
| Server plugin runtime: built-in plugins in process, installed plugins isolated, per-plugin storage, install from a git source | Built |
| Plugin tools | Built |
| Plugin trackers and forges; Linear, GitHub and GitLab as built-in plugins | Built. The app's Integrations tab shows a panel per tracker in effect: the Linear and GitHub plugins contribute their own (`apps/native/plugins/{linear,github}`), and a tracker whose plugin contributes none gets a generic panel that edits the connection's settings as JSON. Forge status in that tab is still drawn by the Projects view. The Linear and GitHub panels' form rules are still in `autopilot-shared`. |
| Plugin harnesses; the six driven harnesses and the detection-only list as built-in plugins; a harness from an installed plugin, with its worker code approved at install | Built. Two harness-specific lists remain in shared code and are not behind a plugin yet: the model-API hosts the sandbox allows (`apps/worker/kit/src/openshell.rs`) and the Conductor import's `opencode:` model prefix (`apps/server/src/domain/conductor.rs`). |
| Plugin agents | A plugin can add instructions and tools to the engineering, PM and breakout agents. A plugin defining a standalone agent of its own is not built. |
| Installing a plugin's client code: per-computer approval, fetch, a generated build, relaunch | Built for an app started with `pnpm native`. A packaged app that cannot rebuild itself is not covered. |
