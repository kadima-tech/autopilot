# Agent instructions

## Client direction

The native Rust app in `apps/native` (`pnpm native`) is the only client. The
TypeScript workbench and the Electron and Tauri shells have been removed. The
API, worker and contracts remain shared, so a feature that needs new
control-plane data adds it there and consumes it from native. The worker is
Rust (`apps/worker`, the `autopilot-worker` binary). The API is moving to
Rust: `apps/server` (`autopilot-server`) owns the port and the database,
answers the routes ported so far and forwards the rest to the TypeScript API
(`apps/api`) it runs behind it. New routes go in `apps/server`; moving one is
described in `docs/server.md`.

## Code structure: one implementation, reused

- Never duplicate logic. The moment the same function, rule, payload, wording
  or UI pattern is needed in a second place, extract it into a shared module
  and make both callers use it. Copying it a second time is never acceptable.
- Look before you write: search for an existing module (in `apps/native`:
  `shared` for pure logic, `ui` for components, `chat` for the chat, `plugin`
  for what a view and the host exchange, `kit` for what built-in views share)
  and extend it rather than adding a parallel version.
- A plugin crate under `apps/native/plugins/` never depends on another plugin
  crate. Code two of them need moves to `kit`.
- Integrations live in `plugins/` (Linear, GitHub, GitLab), one folder per
  built-in server plugin. A tracker's connection panel in the app is its
  plugin's client half (`apps/native/plugins/linear`, `.../github`),
  contributed into the Projects view's `integrations` slot; the Projects
  crate names no tracker. What connection panels share is in
  `autopilot_kit::tracker_panel`. `apps/api` never imports from
  `plugins/`: it reaches a tracker or forge through its registry
  (`apps/api/src/domain/trackers.ts`, `apps/api/src/domain/providers`), and
  never branch on a tracker's or forge's name. A plugin may import from
  `apps/api`. Tests that need a tracker or forge in effect call
  `startBuiltinPlugins`.
- Harnesses are plugins, in two halves. `plugins/harness-*` holds the
  harness's declaration as data (`definition.json`, typed by `definition.ts`)
  and `server.ts`, which registers it on the control plane. Its worker half
  is a Rust crate, `apps/worker/plugins/harness-*`, that implements
  `WorkerHarness` from `apps/worker/kit` (`autopilot-worker-kit`) and
  `include_str!`s the same `definition.json`; the worker lists the crates in
  `apps/worker/src/registry.rs`. Shared code never names a harness; it reads
  the registry (`HARNESS_DEFINITIONS` and the functions beside it in
  `packages/contracts/src/harnesses`, `registry::harness` in the worker). A
  harness crate uses the kit but never another harness crate; anything two
  of them need moves to the kit. Tests get the built-in harnesses from the
  preload each package's `test` script names.
- A view in `apps/native` is a plugin contribution. The host window knows no
  view by type: do not add a per-view field, match or call to it. Views reach
  each other through intents. See `docs/architecture/06-plugin-architecture.md`.
- When you find two implementations of the same thing, consolidate them into
  one in the same change and delete the other, rather than adding a third.
- In `apps/native`, pure logic (rules, payloads, wording, parsing) lives in
  `autopilot-shared` with unit tests; GPUI code only renders it. A port of a
  `packages/contracts` helper exists once, in `shared`, and keeps the
  contract's tests.

## Contracts: TypeScript and Rust

`packages/contracts` (TypeScript) and `crates/contracts` (Rust,
`autopilot-contracts`) are the same contract in two languages until the API
moves to Rust (the worker already has); then the TypeScript package goes. Rust code uses
the crate, never a copy of a contract type or rule.

- A change to a contract changes both in the same commit. TypeScript is the
  source of the generated fixtures in `packages/contracts/src/fixtures`:
  `conformance.json` (every zod schema's verdicts), `constants.json` and
  `prompts.json`, plus `harness-definitions.json` (the built-in harness
  plugins' definitions, as test data). Regenerate them with
  `pnpm --filter @autopilot/contracts fixtures`; the TypeScript tests fail when
  one is stale and the Rust tests fail when the Rust answers differently.
- Validated input is a `#[contract]` struct or enum: field rules
  (`trim`, `min`, `max`, `default`, `nullable`, …) give it a zod-compatible
  schema with zod's own issue messages; a `rest` field keeps unknown keys
  (`z.looseObject`). Read models are `#[view]`.
- Long texts and tables (prompts, rules, skill packs) are read from the
  generated constants, and the built-in plugins and layout from
  `workspace.defaults.json`, so they exist once. Harnesses are plugins on both
  sides: Rust reads them from `harnesses::set_harness_definitions`, like
  `setHarnessDefinitions`, and computes nothing from them up front.
- In `apps/native`, contract logic comes from `autopilot-contracts`; `shared`
  keeps only presentation and the app's lenient read models.



Follow [`skills/pull-request/SKILL.md`](skills/pull-request/SKILL.md). The short
version:

- The platform owns git: do not commit, push, rebase or open a pull request with
  `gh`/`glab`. The platform commits the worktree and opens the PR.
- Start from the latest base. The platform creates each workstream from a fresh
  `origin/<base>` fetch; never start from a stale checkout or the primary
  repository.
- Give parallel subagents their own worktrees and branches under `.autopilot/`,
  never a shared checkout.
- Work is done only when the branch is on the remote, the PR is open against the
  correct base, and there are no merge conflicts. Record what you actually ran;
  an unrun check is not passing.

## Development

- Install: `pnpm install`
- Typecheck: `pnpm typecheck`
- Test: `pnpm test`
- Run: `pnpm dev` (api and worker), then `pnpm native` for the client
- Native checks: `pnpm native:test`, `pnpm native:build`, `pnpm native:clippy`
- Screenshots of the native app work with the screen locked, the display
  asleep or no window shown, and need no Screen Recording permission: the app
  writes the frame it rendered itself. Never use `screencapture`. Run
  `pnpm native -- --capture /abs/shot.png --capture-delay-ms 4000
  --exit-after-capture --capture-hidden [--screen … | --workstream ws_… | --task ptask_…]`
  against a running stack, then `autopilot image add`. No stack is running in
  an agent's run, so start your own with `pnpm preview --name <name>` in the
  background: an isolated stack on a free port with its own data folder
  (`.data-preview/<name>`), its worker approved, and one demo account per
  harness. Wait for its `[preview] ready: <url>` line (a first start builds
  for a few minutes and says so), create the data the screen needs through
  its API (`POST <url>/api/commands`), capture with the command it prints
  (`AUTOPILOT_API_URL=<url> pnpm native -- --capture …`), then stop it.
  `--task` opens that task's detail.
  A view that needs a live agent session can be rendered from a fixture
  instead, as `cargo run -p autopilot-chat --example transcript -- --capture
  <png>` does; `cargo run -p autopilot-ui --example gallery` shows
  the UI components. A capture that would be blank is an error (exit 1, no
  file), and a `capture note:` line on stderr says what the image does not
  show; put that in the caption. Never claim a screenshot is infeasible
  without trying this; if it truly fails, give the real error to
  `autopilot image unavailable`.
  Details: `docs/architecture/03-native-surfaces.md`.
- Server (Rust): `pnpm server:test`, `pnpm server:clippy`. The parity test
  starts the server and the TypeScript API, so it needs `pnpm install`. A
  route the server owns keeps its TypeScript handler as the reference until
  the TypeScript API goes; change both, or the parity test fails.
- Worker (Rust): `pnpm worker:test`, `pnpm worker:clippy`; `pnpm harnesses`
  shows what the worker detects on this machine. `pnpm dev` builds the worker
  before it starts it. What the native app and the worker both need from the
  OS (secure store, machine id) is in `crates/platform`.
- Contracts (Rust): `pnpm contracts:test`, `pnpm contracts:clippy`; after a
  contract change, `pnpm --filter @autopilot/contracts fixtures`
- Every Rust crate is in the root Cargo workspace (`Cargo.toml`); build output
  is in `target/`.
- Never commit runtime data (`.data/`, `.data-preview/`, `.data-native/`,
  `target/`). Preview stacks and database files stay local.
