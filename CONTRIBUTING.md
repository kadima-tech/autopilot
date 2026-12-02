# Contributing

Thanks for helping. This page covers how to get the code running, how a change
gets in, and what a change is expected to include.

## Before you start

- **Bugs and small fixes:** open a pull request, or an issue first if you are
  unsure it is a bug.
- **Features and larger changes:** open an issue first so we can agree on the
  shape before you spend time on it.
- **Security issues:** do not open a public issue; see [SECURITY.md](SECURITY.md).

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

## Local dev loop

You need Node 22+ with pnpm (`corepack enable` picks up the pinned version) and
Rust 1.90+.

```sh
pnpm install
pnpm dev
```

`pnpm dev` starts the API (`http://127.0.0.1:3001`) and the runtime worker.
Run `pnpm native` in another terminal for the native client; it attaches to the
running API (or starts the stack itself). The API port must be free. More
detail, including a throwaway second stack: [docs/portal/local-setup.md](docs/portal/local-setup.md).

## .data

Everything stateful lives in `.data/` (git-ignored): `.data/repos/<repoId>.git`
holds the bare mirrors (the only shared object store), `.data/worktrees/<wsId>/`
holds one worktree per workstream and per run, and the PGlite (embedded Postgres
17) database files also live there. `pnpm reset` wipes `.data` for a clean start.
Never commit anything under `.data` or `.data-*`.

## Repository rules

[AGENTS.md](AGENTS.md) is the guide for this repository, for people and coding
agents alike. The rules you are most likely to meet:

- **One implementation.** Never duplicate a function, rule, payload, wording
  or UI pattern; extract it into the shared module and reuse it.
- **The native app is the only client.** New screens and client behaviour go
  in `apps/native`; new API routes go in the Rust server (`apps/server`).
- **Contracts change in both languages at once.** A change to
  `packages/contracts` changes `crates/contracts` in the same commit, and the
  fixtures are regenerated with `pnpm --filter @autopilot/contracts fixtures`.
- **Docs follow the code.** Routes, commands, MCP tools and crates are
  documented where they are declared; run `pnpm docs:generate` and commit what
  it writes. `pnpm docs:check` runs on every pull request.
- **Design.** UI follows [DESIGN.md](DESIGN.md).

## Checks

Run what your change touches before you open a pull request:

```sh
pnpm typecheck
pnpm test             # contracts, API and plugin suites
pnpm contracts:test   # Rust contracts against the TypeScript fixtures
pnpm server:test      # the Rust control plane
pnpm worker:test      # the Rust worker and its harness plugins
pnpm native:test      # native app logic
pnpm native:clippy
pnpm docs:check
```

CI runs the same suites on every pull request.

## Pull requests

- Keep a pull request to one change, with a title that says what it does.
- Say what changed, why, and how you verified it. A check you did not run is
  not passing.
- A bug fix comes with a test that fails before the fix and passes after it.
- A visible change to the native app comes with a screenshot; the app can
  capture its own window (see "Development" in [AGENTS.md](AGENTS.md)).
- Never commit secrets, tokens, local data directories or build output.

By contributing, you agree that your contributions are licensed under the
repository's license.
