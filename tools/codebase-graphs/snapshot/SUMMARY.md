# Codebase graph snapshot

Commit `d255cc58`, history 2026-11-08 to 2026-11-24 (994 commits, 916 source files, 15712 functions and types). Age is measured as of 2026-11-24.

hotspot score = revisions × cyclomatic complexity (lizard, summed per file). degree = shared commits / min(revisions), ignoring commits that touch more than 30 source files.

## Authors

- Jacobus Meulen (also Sjaak Meulen, sjaakiejj) — person, 621 commits, 199289 lines added
- Autopilot — bot, 372 commits, 243334 lines added
- check — person, 1 commits, 0 lines added

## Hottest files

| Score | Revisions | Complexity | Lines | Owner | Path |
|---:|---:|---:|---:|---|---|
| 278293 | 151 | 1843 | 6267 | Autopilot | `apps/api/src/domain/commands.ts` |
| 48848 | 71 | 688 | 2233 | Autopilot | `apps/api/src/domain/planning.ts` |
| 30888 | 156 | 198 | 2830 | Autopilot | `packages/contracts/src/index.ts` |
| 30178 | 79 | 382 | 1441 | Autopilot | `apps/api/src/routes.ts` |
| 18100 | 50 | 362 | 1032 | Jacobus Meulen | `apps/api/src/domain/worker-hub.ts` |
| 16820 | 29 | 580 | 2136 | Autopilot | `apps/api/src/domain/design-review.ts` |
| 14700 | 60 | 245 | 2467 | Jacobus Meulen | `apps/native/shared/src/api.rs` |
| 14023 | 37 | 379 | 1001 | Jacobus Meulen | `packages/contracts/src/chat.ts` |
| 13590 | 45 | 302 | 1008 | Jacobus Meulen | `apps/api/src/domain/chat/sources/workstream.ts` |
| 13340 | 29 | 460 | 3482 | Autopilot | `apps/native/plugins/settings/src/settings.rs` |
| 10980 | 36 | 305 | 1916 | Autopilot | `apps/native/shared/src/planning.rs` |
| 8778 | 42 | 209 | 633 | Jacobus Meulen | `apps/api/src/domain/views.ts` |
| 6820 | 22 | 310 | 1610 | Jacobus Meulen | `crates/contracts/src/chat.rs` |
| 6409 | 13 | 493 | 1719 | Autopilot | `plugins/github/github.ts` |
| 6206 | 29 | 214 | 2164 | Autopilot | `apps/native/plugins/engineering/src/view/detail.rs` |

## Hottest directories

| Score | Revisions | Lines | Files | Directory |
|---:|---:|---:|---:|---|
| 462459 | 1450 | 70821 | 246 | `apps/api/src/domain` |
| 67126 | 656 | 44577 | 103 | `apps/native/shared/src` |
| 53064 | 443 | 14786 | 68 | `packages/contracts/src` |
| 34314 | 189 | 3098 | 21 | `apps/api/src` |
| 16257 | 300 | 18611 | 52 | `crates/contracts/src` |
| 13711 | 48 | 4795 | 7 | `apps/native/plugins/settings` |
| 13355 | 111 | 6370 | 21 | `plugins/github` |
| 10668 | 183 | 6064 | 23 | `apps/native/chat/src` |
| 9491 | 177 | 6738 | 19 | `apps/native/plugins/planning` |
| 7635 | 81 | 3303 | 9 | `apps/native/plugins/engineering` |
| 7328 | 78 | 6825 | 27 | `apps/worker/src` |
| 7058 | 233 | 6572 | 26 | `apps/native/engineering/src` |

## Files that change together

| Degree | Shared commits | File | File |
|---:|---:|---|---|
| 63% | 95 | `apps/api/src/domain/commands.ts` | `packages/contracts/src/index.ts` |
| 68% | 63 | `apps/api/src/db/schema.ts` | `packages/contracts/src/index.ts` |
| 61% | 56 | `apps/api/src/db/schema.ts` | `apps/api/src/domain/commands.ts` |
| 61% | 48 | `apps/api/src/routes.ts` | `packages/contracts/src/index.ts` |
| 57% | 45 | `apps/api/src/domain/commands.ts` | `apps/api/src/routes.ts` |
| 56% | 44 | `apps/api/src/db/schema.ts` | `apps/api/src/routes.ts` |
| 61% | 36 | `apps/api/src/server.ts` | `packages/contracts/src/index.ts` |
| 79% | 33 | `apps/api/src/domain/views.ts` | `packages/contracts/src/index.ts` |
| 64% | 32 | `apps/api/src/domain/worker-hub.ts` | `packages/contracts/src/index.ts` |
| 52% | 31 | `apps/api/src/domain/commands.ts` | `apps/api/src/server.ts` |
| 54% | 27 | `apps/api/src/domain/commands.ts` | `apps/api/src/domain/worker-hub.ts` |
| 60% | 25 | `apps/api/src/domain/commands.ts` | `apps/api/src/domain/views.ts` |
| 56% | 25 | `apps/api/src/domain/chat/sources/workstream.ts` | `apps/api/src/domain/commands.ts` |
| 53% | 24 | `apps/api/src/domain/chat/sources/workstream.ts` | `packages/contracts/src/index.ts` |
| 85% | 22 | `apps/native/engineering/src/host.rs` | `apps/native/engineering/src/main.rs` |

## Largest complex functions

| Complexity | Lines | File | Function |
|---:|---:|---|---|
| 178 | 504 | `apps/api/src/domain/commands.ts` | `execute` line 637 |
| 134 | 326 | `apps/api/src/domain/projector.ts` | `project` line 104 |
| 115 | 346 | `apps/api/src/domain/design-review.ts` | `runDesignStage` line 1330 |
| 113 | 382 | `apps/api/src/domain/chat/sources/workstream.ts` | `grant` line 750 |
| 96 | 222 | `apps/api/src/domain/commands.ts` | `completeRun` line 7117 |
| 92 | 167 | `plugins/canvas/canvas.ts` | `applyOps` line 258 |
| 89 | 249 | `apps/api/src/domain/commands.ts` | `createTask` line 2680 |
| 88 | 219 | `apps/api/src/domain/worker-hub.ts` | `(anonymous)` line 676 |
| 79 | 139 | `apps/api/src/domain/planning.ts` | `applyActionNow` line 2462 |
| 72 | 260 | `plugins/github/github.ts` | `syncGithubIntegration` line 1465 |
| 70 | 152 | `packages/contracts/src/routing.ts` | `validateRoutingPolicy` line 838 |
| 69 | 227 | `plugins/linear/linear.ts` | `syncLinearIntegration` line 763 |
| 66 | 149 | `apps/api/src/domain/commands.ts` | `updateProjectTask` line 5534 |
| 63 | 102 | `apps/api/src/domain/planning.ts` | `tool` line 1381 |
| 61 | 148 | `apps/api/src/domain/commands.ts` | `integrate` line 6904 |

## Where integrations live

- **GitHub** (forge) — 22 files, units: autopilot-plugin-github, @autopilot/plugin-github. REST (api.github.com), OAuth, git credentials and pull requests. TypeScript plugin plus the native Projects panel.
- **GitLab** (forge) — 5 files, units: @autopilot/plugin-gitlab. GitLab REST (gitlab.com/api/v4) and merge requests. Server plugin only; the native app has no GitLab panel.
- **Linear** (tracker) — 4 files, units: autopilot-plugin-linear, @autopilot/plugin-linear. Linear GraphQL (api.linear.app) and issue images. TypeScript plugin plus the native Projects panel.
- **Claude** (llm) — 7 files, units: autopilot-worker-harness-claude, @autopilot/plugin-harness-claude. Anthropic Claude Code harness. Worker adapter reads the keychain credential; the TypeScript plugin registers the harness.
- **Codex** (llm) — 9 files, units: autopilot-worker-harness-codex, @autopilot/plugin-harness-codex. OpenAI Codex harness (app-server and OAuth). Worker adapter plus the TypeScript plugin that registers it.
- **Grok** (llm) — 3 files, units: autopilot-worker-harness-grok, @autopilot/plugin-harness-grok. xAI Grok harness. Worker adapter plus the TypeScript plugin that registers it.
- **OpenCode** (llm) — 3 files, units: autopilot-worker-harness-opencode, @autopilot/plugin-harness-opencode. OpenCode harness. Worker adapter plus the TypeScript plugin that registers it.
- **Antigravity** (llm) — 3 files, units: autopilot-worker-harness-antigravity, @autopilot/plugin-harness-antigravity. Antigravity harness. Worker adapter plus the TypeScript plugin that registers it.
- **DSH** (llm) — 3 files, units: autopilot-worker-harness-dsh, @autopilot/plugin-harness-dsh. DSH harness. Worker adapter plus the TypeScript plugin that registers it.
- **PostgreSQL** (database) — 12 files, units: autopilot-server, @autopilot/api. sqlx Postgres pool in the Rust server and the pg driver in the TypeScript API. docker-compose.yml runs Postgres 17 for a full install.
- **PGlite** (database) — 16 files, units: autopilot-server, @autopilot/api. Embedded Postgres: pglite-rs in the Rust server and @electric-sql/pglite in the TypeScript API. The default local database.
- **WebSocket** (transport) — 2 files, units: autopilot-worker, @autopilot/api. Worker hub. tokio-tungstenite on the Rust worker, the ws package on the TypeScript API.
- **HTTP API** (transport) — 14 files, units: @autopilot/plugin-github, @autopilot/plugin-canvas, @autopilot/plugin-linear, @autopilot/plugin-gitlab, autopilot-server, @autopilot/api. axum in the Rust server, which owns the port, and fastify in the TypeScript API it still proxies to.
- **OS secret store** (platform) — 6 files, units: autopilot-worker-harness-claude, autopilot-shared, autopilot-platform. Keychain, Secret Service and DPAPI. crates/platform is the shared store; the native vault and the Claude harness read it.
- **MCP** (transport) — 9 files, units: autopilot-shared, @autopilot/contracts, autopilot-contracts, autopilot-server, @autopilot/api. Model Context Protocol server: token auth, routes and the project tools exposed to MCP clients.
- **GPUI** (toolkit) — 186 files, units: autopilot-plugin-engineering, autopilot-plugin-workspace, autopilot-plugin-planning, autopilot-plugin-projects, autopilot-plugin-settings, autopilot-plugin-design, autopilot-plugin-canvas, autopilot-plugin-linear, autopilot-plugin-github, autopilot-engineering, autopilot-plugin, autopilot-chat, autopilot-kit, autopilot-ui. The native UI toolkit. The shell crate depends on the gpui crate; chat, ui, kit and the view plugins call it directly.
- **Webhook secret field** (secret) — 3 files, units: @autopilot/contracts, autopilot-contracts, @autopilot/api. Not a webhook receiver. webhookSecret is a credential slot stored with project integrations. Other “webhook” strings in the tree are sample ticket text in tests.

## How to read a flag

- hot: one of the 15 highest revision × complexity scores (files of at least 40 lines)
- complex: a function at or above cyclomatic complexity 20, or a file at or above 200
- long: 800 lines of code or more
- island: one author owns at least 85% of the added lines, with 8 or more revisions and 100 lines
- coupled: changes with another file on at least 60% of the less-changed file's commits, 6 or more times

