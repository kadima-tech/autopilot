# Autopilot

Autopilot is a self-hosted control plane for coding agents. You give it
projects and tickets. It runs agents such as Claude Code, Codex and OpenCode
on your own computers, each in its own git worktree and branch, and brings
the results back as pull requests for you to review.

## Why

Coding agents are good at doing a task. They are not good at owning the work
around it: which branch it lives on, which computer runs it, what it may touch,
what it costs, who approved what, and what happens when a run dies halfway.
Every agent CLI solves a slice of that differently, and none of them share
state.

Autopilot's goal is to be the one place that owns that work, whatever agent
does the typing:

- **The platform owns the hand-off, not the agent's git.** Every workstream
  gets its own worktree and branch, where agents use git freely; the platform
  pushes the branch, opens the pull request and keeps main behind review.
- **Agents are plugins.** A harness (Claude Code, Codex, OpenCode, Grok, …)
  plugs in behind one adapter interface. Switching agents does not change how
  work is planned, run or reviewed.
- **Your computers, your credentials.** The control plane and the workers run
  where you put them: one laptop, or a server plus any number of machines.
  Credentials are sealed to the worker that needs them.
- **Everything is recorded.** Runs, approvals, tool calls and decisions go to
  an event log you can replay and audit.

## What's in the box

| Part | Where | What it does |
| --- | --- | --- |
| Control plane | `apps/server` (Rust), with the built-in plugins compiled in and installed WebAssembly plugins run by `apps/plugin-runner` | Projects, tickets, workstreams, leases, approvals, the event log, the HTTP and MCP APIs |
| Worker | `apps/worker` (Rust) | Runs on each computer, takes leases and drives the harness CLIs |
| Native app | `apps/native` (Rust, GPUI) | The client: planning, engineering, design, approvals, diffs |
| Contracts | `crates/contracts`, `packages/contracts` | The wire contract in Rust; the TypeScript package keeps only the types the docs read |
| Plugins | `plugins/`, `apps/native/plugins/`, `apps/worker/plugins/` | Trackers (Linear, GitHub Issues), forges (GitHub, GitLab), harnesses, views |

The native app is macOS-focused today. The control plane and worker also run
on Linux, and the worker runs on Windows.

## Status

Autopilot is early and changes quickly. Expect breaking changes to the API,
the database schema and the plugin interfaces between versions.

## Getting started

You need Node 22+ with pnpm, and Rust 1.90+.

```sh
pnpm install
pnpm dev        # control plane on http://127.0.0.1:3001 and a local worker
pnpm native     # the native app, in another terminal
```

The first start seeds a demo project with a git repository and a local
runtime. Everything runs locally with an embedded database (PGlite); nothing
leaves your machine except what the agents you configure send to their
providers. Install at least one harness CLI (`claude`, `codex` or `opencode`)
and sign in to it; `pnpm harnesses` shows what the worker detects.

To run the control plane on a server and connect other computers to it, see
[docs/deployment.md](docs/deployment.md).

## Documentation

- [Local setup](docs/portal/local-setup.md): the development stack in detail.
- [System overview](docs/portal/architecture.md) and
  [core components](docs/architecture/00-core-components.md): how the pieces
  fit.
- [Using the API](docs/portal/api.md) and [external MCP clients](docs/mcp.md).
- [Plugin development](docs/portal/plugins.md).
- [Deployment](docs/deployment.md) and [Windows workers](docs/windows-runtime.md).
- Features: [planning](docs/planning.md), [design tickets](docs/design-tickets.md),
  [GitHub Issues](docs/github-issues.md), [project vault](docs/project-vault.md),
  [voice](docs/voice.md), [sandboxed runs with OpenShell](docs/openshell.md).

## Contributing

Contributions are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md); the
repository's rules (code structure, contracts, docs) are in
[AGENTS.md](AGENTS.md), which applies to people and agents alike. Please follow
the [code of conduct](CODE_OF_CONDUCT.md), and report security issues as
described in [SECURITY.md](SECURITY.md), not in public issues.

## License

A license has not been chosen yet. Until one is added in `LICENSE`, no rights
to use, copy or distribute this code are granted.
