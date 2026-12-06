# Plugin development

Autopilot is a small core with everything else contributed by plugins: the
trackers, the forges, every harness, the design canvas and every view in the
native app. A plugin you write goes through the same interfaces the built-in
ones use. This page walks through building one; the reasoning behind the
design is in [Plugin architecture](../architecture/06-plugin-architecture.md).

## What a plugin is

A plugin is a manifest plus up to three pieces of code:

| Half | Runs | Written against | Can provide |
| --- | --- | --- | --- |
| Server | On the control plane: in its own locked-down Node process for an installed plugin; a built-in one in the plugin host's Node process, or compiled into the server when its manifest says `"runtime": "native"` | `@autopilot/plugin-api` ([reference](reference/plugin-host-api.md)) | Agent tools, trackers, harness definitions, agent instructions, workflow event handlers |
| Client | Inside the native app, on each computer that approves it | The `autopilot-plugin` crate (`apps/native/plugin`) | Views, tabs, palette commands, chat widgets, panels |
| Worker | Inside the worker process (approved by name at install) | `examples/plugins/echo-harness/worker.mjs` shows the shape | A harness's adapter |

The manifest says which halves exist and what the plugin contributes; it is
the only part every side reads. Its fields are in the
[manifest reference](reference/plugin-manifest.md).

## Try the example

`examples/plugins/hello` has a server half with two tools that keep notes in
the plugin's own storage, a line added to the engineering agent's
instructions, and a client half with a view. Install it on a local stack from
a `path` source (a folder on the control plane's own disk):

```sh
curl -s -X POST http://127.0.0.1:3001/api/commands \
  -H 'content-type: application/json' \
  -d '{"type":"plugin.install","payload":{"source":{"kind":"path","path":"'"$PWD"'/examples/plugins/hello"}}}'
```

`GET /api/workspace` now lists `example.hello` with `"server":{"state":"running"}`,
and the tool library (`GET /api/tools`) has `example.hello.remember` and
`example.hello.recall`, granted to the engineering and PM agents. The same
install is in the app under Settings → Plugins, which also takes a pasted
manifest.

While developing, turn the plugin off and on to load your changed code: the
control plane stops an installed plugin's process when it goes out of effect
and starts a fresh one when it comes back.

```sh
curl -s -X POST http://127.0.0.1:3001/api/commands -H 'content-type: application/json' \
  -d '{"type":"plugin.disable","payload":{"pluginId":"example.hello"}}'
curl -s -X POST http://127.0.0.1:3001/api/commands -H 'content-type: application/json' \
  -d '{"type":"plugin.enable","payload":{"pluginId":"example.hello"}}'
```

## The manifest

An installed plugin keeps its manifest in `autopilot-plugin.json` at the root
of its source. A minimal one with a server half:

```json
{
  "manifestVersion": 1,
  "id": "acme.standup",
  "name": "Standup notes",
  "version": "0.1.0",
  "description": "Keeps a running standup log agents can read and add to.",
  "source": { "kind": "path", "path": "." },
  "permissions": ["agents:extend"],
  "server": { "entry": "server.mjs", "api": 1 }
}
```

- `id` namespaces everything the plugin provides: its tools are
  `acme.standup.<tool id>`, its contributions `acme.standup/<id>`.
- `permissions` are shown where the plugin is installed. Some extension
  points require one: `agents:extend` to add agent instructions, `tasks:write`
  to provide a tracker, and `worker:execute` (which the installer must approve
  by name) to have a worker half.
- `server.api`, `client.sdk` and `worker.api` state the API version the code
  was written for. A newer one than the control plane provides is refused
  with a message to update; additions never bump them.

## The server half

The entry module default-exports an object with `setup(host)`. `setup`
registers what the plugin provides and nothing else: it runs again whenever
the set of plugins in effect changes, and everything from the previous run is
dropped first.

```js
// server.mjs: plain JavaScript, no imports from outside this folder.
export default {
  setup(host) {
    host.agents?.extend({
      role: "engineering",
      instructions: "Read the standup log with the acme.standup.read tool before you start.",
    });
    host.tools.register({
      id: "read",
      name: "Read the standup log",
      description: "Returns this project's standup entries, newest last.",
      usage: "Read what earlier runs reported. No input.",
      permission: "standup:read",
      roles: ["engineering", "pm"],
      async handler(_input, context) {
        return { entries: (await context.storage.get("log", context.projectId)) ?? [] };
      },
    });
  },
};
```

What `host` offers, member by member, is the
[server plugin API](reference/plugin-host-api.md). In short:

- **Tools.** `host.tools.register` adds a tool to the tool library under
  `<plugin id>.<id>`, granted to the roles it names the first time it is seen.
  After that the operator owns the grant: a revoked grant stays revoked. A run
  holding the grant is told the tool's `usage` and calls it with
  `autopilot tool <key> '<json>'` inside the run, which posts to
  `POST /api/agent/tools/call/:key` with the run's own lease token.
- **Storage.** `host.storage` (and `context.storage` in a handler) is JSON
  values in named collections, bound to your plugin's id. There is no SQL and
  no access to core tables. Uninstalling the plugin deletes its data.
- **Agents.** `host.agents.extend` appends instructions to every run or turn
  in a role (`engineering`, `pm`, `breakout`), after the platform's own rules.
- **Trackers.** `host.trackers.register({ id, label, list })` lets a project
  connect your ticket service; `list` returns the tickets of one connection
  and the control plane imports them as board cards.
- **Harnesses.** `host.harnesses.define(definition)` describes a coding agent
  your worker half runs. `examples/plugins/echo-harness` is a complete one.

Members such as `host.trackers` and `host.agents` are optional: a control
plane that predates them does not offer them, so use `?.` and the plugin
degrades instead of failing.

### What an installed plugin's process can do

It runs under Node's permission model with an empty environment: it can read
only its own folder, cannot write files, start processes or worker threads,
load native add-ons, or see environment variables, so it never holds the
operator or worker token. It can make outbound network requests. These limits
are tested in `apps/plugin-host/src/plugins/runtime.test.ts`.

For editor types, write the plugin in TypeScript against
`@autopilot/plugin-api` (`definePlugin`, `PluginHost`, `PluginTool`, …) and
compile it to a single JavaScript file; the installed entry must be plain
JavaScript with no dependencies outside its folder.

## The client half

A view, tab, palette command, chat widget set or panel is native Rust (GPUI)
code compiled into the app. The crate depends on `autopilot-plugin` by version
and exposes `pub fn plugin() -> Box<dyn autopilot_plugin::Plugin>`; its
`register` registers each contribution's code under the id the manifest
declares. `examples/plugins/hello/client` is one, and the built-in views under
`apps/native/plugins` are more.

Because building a plugin runs its code, nothing is built because the control
plane lists it. On each computer:

```sh
pnpm native:plugins approve example.hello
pnpm native
```

`pnpm native` fetches each approved plugin's source, generates a small crate
that builds the app with it, and starts that build; Settings → Plugins offers
**Install on this computer** for the same thing. Details are in
[Plugin architecture](../architecture/06-plugin-architecture.md#installing-a-plugins-client-code-on-a-computer).

## The worker half and harnesses

A harness has two halves: its definition (data: name, how to detect it, its
settings and sign-in methods) and the adapter that drives one run. For the
built-in harnesses the definition is `plugins/harness-*/definition.json`,
which the server compiles in (their server half is native), and the adapter
is a Rust crate under `apps/worker/plugins`, implementing `WorkerHarness`
from `autopilot-worker-kit`.

An installed plugin's harness is accepted and packaged by the control plane
(its manifest needs a `worker` half and an approved `worker:execute`), but the
Rust worker does not load JavaScript worker code yet: it logs the
`plugins.update` it receives and runs only its built-in harnesses. Until that
changes, a new harness means a new built-in harness plugin in this repository.

## Built-in plugins

A plugin that ships with Autopilot lives in `plugins/<name>/`: `plugin.json`
(its manifest, with `"source": { "kind": "builtin" }`), `server.ts` (its
`setup`, which receives a `TrustedHost` from `apps/plugin-host/src/plugins/trusted.ts`
with core services an installed plugin is not given), and its code and tests.
HTTP routes are a separate `routes` export, registered at start whether the
plugin is on or not, answering 404 while it is off. A built-in plugin turned off
is gone from every registry, because the control plane never imports a plugin
directly; tests that need one call `startBuiltinPlugins`.

The rules that keep plugins independent (no plugin names another, shared code
names no tracker, forge or harness) are in [Repository rules](../../AGENTS.md)
and enforced by tests. A new built-in plugin appears in the
[component inventory](reference/components.md) and the
[manifest reference](reference/plugin-manifest.md) when you run
`pnpm docs:generate`; `pnpm docs:check` fails if its `plugin.json` is invalid.
