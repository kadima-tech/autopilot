# Codebase graphs

Two interactive maps of this repository, regenerated from the checkout with one command. Both open offline in a browser.

```bash
tools/codebase-graphs/generate.sh
```

Then open:

- [snapshot/index.html](snapshot/index.html) — both graphs, plus the tables for this commit
- [snapshot/structure.html](snapshot/structure.html) — modules, functions, types, and where each external system lives
- [snapshot/hotspots.html](snapshot/hotspots.html) — change frequency crossed with complexity, in the style of a CodeScene hotspot map
- [snapshot/SUMMARY.md](snapshot/SUMMARY.md) — the same numbers, as text

The script builds a virtualenv in this folder on first run and installs the pinned packages in `requirements.txt`. Later runs stay offline. Nothing here reads `.env` or writes author emails. The generator refuses to save the snapshot if a token or an email would be included.

## Structure

Crates come from `cargo metadata --offline`. TypeScript packages come from each `package.json`. Rust, TypeScript and JavaScript are parsed with tree-sitter. The view is grouped the way the repo is built:

1. **Core** — `crates/` and `packages/` (the two copies of the contract), then the Rust server and the TypeScript API.
2. **Plugins** — the TypeScript server plugins in `plugins/` (GitHub, GitLab, Linear, Canvas, and one folder per harness).
3. **Worker** — `apps/worker` plus `apps/worker/plugins/harness-*`.
4. **Native** — the GPUI shell (`apps/native/engineering`) and the crates under it (`shared`, `ui`, `chat`, `kit`, `plugin`).
5. **Views** — the native view plugins (`apps/native/plugins/*`).
6. **Services / Platform** — GitHub, GitLab, Linear, each model harness, PostgreSQL, PGlite, the HTTP API, the worker WebSocket, MCP, the OS secret store, GPUI, and the stored `webhookSecret` field.

Color on a crate is its hotspot score, so the boxes that hurt are red before you open them. Click a box to see its dependencies and which external systems it talks to. Double-click to go from the crate to a folder to a file, then to the functions and types in that file. Orange edges are calls from the selected function; blue edges are callers.

Calls are resolved by name (same file, then a resolved import). This is not a type-checked rust-analyzer graph.

There is no inbound webhook receiver. `webhookSecret` is a credential slot on project integrations (`packages/contracts`, `crates/contracts`, `apps/api/src/domain/project-integrations.ts`). Other “webhook” strings in the tree are sample ticket text in tests.

## Hotspots

The enclosure map follows the reading of a CodeScene hotspot view:

| Encoding | Meaning |
|---|---|
| Area | Lines of code (lizard), or complexity if you switch size |
| Color | How often the file changes. Blue is quiet, red changes the most |
| Left-hand rank | Revisions × cyclomatic complexity |

The other two tabs:

- **Coupling** — files changed in the same commit. Degree is shared commits divided by the revisions of the less-changed file. Commits that touch more than 30 source files are revisions, not coupling, so a bulk move does not glue the tree together.
- **Functions** — every function at cyclomatic complexity 10 or above, or 80 lines or above. Sort the columns.

A file is flagged **hot** (top 15 scores), **complex** (a function at 20 or a file at 200), **long** (800 lines), **island** (one author owns at least 85% of the added lines), or **coupled** (degree at least 60% across 6 or more commits).

Ownership is the share of *added lines*, which is the code-maat entity-ownership measure. Git names that belong to one person are merged. The label is the name used most often, and the other spellings are listed. Emails are discarded and never written out.

## What this checkout shows

History runs from **2026-11-08 to 2026-11-24** (994 commits). Age is in days across that window, not years. “Old” means the first days of the repository.

One person made the human commits, under the git names Jacobus Meulen (the label, because it is the most frequent), Sjaak Meulen and sjaakiejj: **621 commits, 199,289 lines added**. The Autopilot bot made **372 commits and more added lines (243,334)**. A third name, `check`, has a single commit and no source lines. The bot owning a file means it inserted the most lines there, not that a second engineer understands it.

The worst concentration is the TypeScript API, and inside it `apps/api/src/domain`:

| Score | Revisions | Complexity | Lines | Path |
|---:|---:|---:|---:|---|
| 278,293 | 151 | 1,843 | 6,267 | `apps/api/src/domain/commands.ts` |
| 48,848 | 71 | 688 | 2,233 | `apps/api/src/domain/planning.ts` |
| 30,888 | 156 | 198 | 2,830 | `packages/contracts/src/index.ts` |
| 30,178 | 79 | 382 | 1,441 | `apps/api/src/routes.ts` |
| 18,100 | 50 | 362 | 1,032 | `apps/api/src/domain/worker-hub.ts` |

`commands.ts` is in a class of its own. `execute` alone is cyclomatic complexity **178** across **504** lines (line 637). `completeRun`, `createTask`, `updateProjectTask` and `integrate` in the same file are all above 60. It also changes with `packages/contracts/src/index.ts` (95 shared commits), `apps/api/src/db/schema.ts` (56) and `apps/api/src/routes.ts` (45). Those four files move as one cluster: the command surface, the contract barrel, the schema and the route table.

Other functions worth opening: `project` in `projector.ts` (134), `runDesignStage` in `design-review.ts` (115), `grant` in `chat/sources/workstream.ts` (113), `applyOps` in `plugins/canvas/canvas.ts` (92), `syncGithubIntegration` (72) and `syncLinearIntegration` (69).

On the Rust side the hottest files are `apps/native/shared/src/api.rs`, `apps/native/plugins/settings/src/settings.rs` (3,482 lines) and `apps/native/shared/src/planning.rs`. They are real, and they are an order of magnitude under `commands.ts`.

## Repo facts this was built against

The native client is the Rust app in `apps/native` (`pnpm native`). `apps/server` (`autopilot-server`, axum) owns the port and the database and still proxies to the TypeScript API in `apps/api` (fastify). The worker is `apps/worker`. Contracts exist twice, on purpose, until the API moves: `packages/contracts` and `crates/contracts`. Harnesses are plugins with a TypeScript half in `plugins/harness-*` and a Rust half in `apps/worker/plugins/harness-*`. PostgreSQL is sqlx on the server and `pg` on the API; PGlite is the embedded default. `docker-compose.yml` runs Postgres 17.

Checks defined by the repo, not used to build these graphs: `pnpm typecheck`, `pnpm test`, `pnpm native:test`, `pnpm server:test`, `pnpm worker:test`. This folder is Python and does not change application code. Its own check is:

```bash
cd tools/codebase-graphs && python3 -m unittest test_graphs
```

## Tools

| Piece | Tool |
|---|---|
| Crate graph | `cargo metadata` (offline, from `Cargo.lock`) |
| Syntax | tree-sitter (Rust, TypeScript, JavaScript) |
| Cyclomatic complexity and function length | [lizard](https://github.com/terryyin/lizard) 1.26 |
| Revisions, coupling, age, ownership | one `git log -M --numstat` pass, using the measures published with code-maat |
| The map | d3 7.9 (vendored, MIT), inlined into each HTML file so the snapshot needs no network |

Regenerate after a move that matters. The snapshot in git is the picture of commit `d255cc58`.
