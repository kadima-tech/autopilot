# Autopilot for developers

Autopilot is a self-hosted control plane for coding agents. It owns the
workstream, the git worktree and branch, the lease, the approvals and the event
log; the coding agents themselves (Claude Code, Codex, OpenCode and others) are
harnesses plugged in behind one adapter interface. This portal is for people who
build on Autopilot, extend it or work on it.

## Where to start

| You want to | Read |
| --- | --- |
| Run the stack on your machine and change it | [Local setup](local-setup.md), then [Repository rules](../../AGENTS.md) |
| Script Autopilot or build a client | [Using the API](api.md), the [API reference](../api/openapi.yaml) and the [commands](reference/commands.md) |
| Let an external agent read projects, file notes or propose work | [External MCP clients](../mcp.md) and the [MCP tool reference](reference/mcp-tools.md) |
| Add tools, trackers, harnesses or views | [Plugin development](plugins.md), the [manifest](reference/plugin-manifest.md) and the [server plugin API](reference/plugin-host-api.md) |
| Understand how the pieces fit | [System overview](architecture.md) and the [components](reference/components.md) |

## The system in one picture

```text
 native app (apps/native) ── HTTP + server-sent events ──┐
 MCP clients ─────────────── POST /api/mcp ──────────────┤
                                                         ▼
                         control plane: autopilot-server (apps/server, Rust)
                          └─ runs the plugins in its plugin host (apps/plugin-host, Node)
                                     │                         │
                              PGlite or Postgres        WebSocket /api/worker
                                                               │
                                       autopilot-worker (apps/worker) on each computer
                                                               │
                                       harness CLIs: claude, codex, opencode, …
```

Everything that is not this core is a plugin: the trackers (Linear, GitHub
Issues), the forges (GitHub, GitLab), every harness, the design canvas and
every view in the native app.

## How these docs stay correct

The portal is built from files in this repository and checked against the
code on every change:

- The reference pages (commands, MCP tools, the plugin manifest, the server
  plugin API, the component inventory) are **generated from the code** by
  `pnpm docs:generate`.
- The **API reference** is OpenAPI, written per area in `docs/api` and
  **verified against the running API**: every route the code registers must be
  documented, and contract tests fail on any answer it does not document.
- The hand-written pages are **checked against the code** by
  `pnpm docs:check`: every path, script, identifier and example manifest they
  mention must exist and be valid.

A change that adds a route, a command, a crate or an MCP tool, or renames
something a page mentions, fails the check until the docs follow. How it works,
and what to do when it fails, is in
[Keeping the docs correct](contributing-docs.md).
