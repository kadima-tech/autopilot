# Agent instructions

## Client direction

The native Rust app in `apps/native` (`pnpm native`) is the only client. The
TypeScript workbench and the Electron and Tauri shells have been removed. The
API, worker and contracts remain shared, so a feature that needs new
control-plane data adds it there and consumes it from native. The worker is
Rust (`apps/worker`, the `autopilot-worker` binary). The control plane is
`apps/server` (`autopilot-server`): every route, the database, the workers'
sockets, the stream and the plugin host (`docs/server.md`). The TypeScript
API it replaced is gone, as is the Node plugin host: built-in plugins are
native Rust in `apps/server/src/plugins`, and installed plugins are
WebAssembly components (Rust SDK in `crates/plugin-sdk`) run by
`apps/plugin-runner`. New routes go in `apps/server`.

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
  `autopilot_kit::tracker_panel`. The server reaches a tracker or forge
  through the plugin host's registries (`NativeTracker`, `NativeForge` in
  `apps/server/src/plugins/native.rs`) and never branches on a tracker's or
  forge's name.
- Harnesses are plugins, in two halves. `plugins/harness-*` holds the
  harness's declaration as data (`definition.json`, typed by
  `HarnessDefinition`) and a manifest whose server half is native
  (`"server": { "runtime": "native", "api": 1 }`): the Rust server compiles
  the definition in (`apps/server/build.rs`) and registers it itself. Its worker half
  is a Rust crate, `apps/worker/plugins/harness-*`, that implements
  `WorkerHarness` from `apps/worker/kit` (`autopilot-worker-kit`) and
  `include_str!`s the same `definition.json`; the worker lists the crates in
  `apps/worker/src/registry.rs`. Shared code never names a harness; it reads
  the registry (`harness_definitions` and the functions beside it in
  `crates/contracts/src/harnesses.rs`, `registry::harness` in the worker). A
  harness crate uses the kit but never another harness crate; anything two
  of them need moves to the kit. Contract tests get the built-in harnesses
  from the frozen `harness-definitions.json` fixture, and
  `crates/contracts/tests/harness_names.rs` enforces these naming rules.
- A view in `apps/native` is a plugin contribution. The host window knows no
  view by type: do not add a per-view field, match or call to it. Views reach
  each other through intents. See `docs/architecture/06-plugin-architecture.md`.
- When you find two implementations of the same thing, consolidate them into
  one in the same change and delete the other, rather than adding a third.
- In `apps/native`, pure logic (rules, payloads, wording, parsing) lives in
  `autopilot-shared` with unit tests; GPUI code only renders it. Contract
  logic comes from `autopilot-contracts`, never a copy in `shared`.

## Comments

Don't add comments. Names, types and tests carry what the code does; git
history carries what it used to do and why it changed.

- A comment is allowed only for a fact the code cannot show: a unit, a limit
  an outside system imposes, a `SAFETY:` note on `unsafe`, or the reason for a
  lint `allow`. Keep it to one line.
- Never write history in a comment: porting notes, the former TypeScript
  implementation, ticket or pull request numbers, what the code used to do.
  Put rationale in the pull request description.
- Doc comments that a macro reads (clap help, the contract macros) are
  output, not comments: keep those.
- A pattern the code must follow is enforced by a lint or a check, not by a
  comment asking for it. Prefer a clippy lint or a test; for comment text,
  extend `scripts/check-comments.mjs` (`pnpm lint:comments`, run in CI).

These are enforced:

- `[workspace.lints]` in `Cargo.toml`, which every crate opts into with
  `[lints] workspace = true`: `#[allow]` is refused, so write
  `#[expect(lint, reason = "…")]`, which also fails once the lint stops
  firing; every `unsafe` block needs a `// SAFETY:` line above it.
- `scripts/check-comments.mjs`: history, ticket numbers, TODO/FIXME/XXX/HACK,
  commented-out code, and plain `//` comments longer than one line.

## Architecture checks

`scripts/check-architecture.mjs` (`pnpm lint:architecture`, run in CI) reads
the workspace with `cargo metadata` and fails when:

- a crate lacks `[lints] workspace = true`;
- a crate is not in a layer of its `LAYERS` table: a new crate is added there
  before it can merge;
- a crate depends on a workspace crate outside the layers its layer may use.
  `contracts` uses only its derive macro; `plugin-sdk` uses no workspace
  crate; the server, the worker crates and the native crates use `contracts`
  and `platform` but never each other; worker harnesses and native plugins do
  not depend on their siblings.

An edge that must break a rule for now goes in `EXCEPTIONS` with its reason,
is printed on every run, and fails once the edge is gone.

## Platform before user

Before an error, a prompt or a screen asks the user to configure, choose or
supply something (a folder, a repository, a computer, a setting, a
credential), check that the platform can't do it itself: it may already know
the answer, or be able to take the step. Ask only for what it cannot, and say
why. "Choose the folder in settings" while the platform could record the
folder itself is the failure this rule exists for.

## A bug fix reproduces the failure first

For a bug, observe the failure before changing code (an
`autopilot investigate run` where it happens, a tool call, or a test that
fails before the change) and prove the fix by running the same reproduction
again. A test that mocks the condition in question does not count on its
own. On a bug ticket, discovery records the reproduction (or is blocked on
the access needed to reproduce it), and `autopilot pr open --reproduced …`
adds its before and after output to the pull request. See
`docs/proposals/agents-investigate-what-the-user-sees.md` §3.4.

## Contracts

`crates/contracts` (Rust, `autopilot-contracts`) is the wire contract and its
source of truth. Rust code uses the crate, never a copy of a contract type or
rule. The docs portal reads it too: every `#[contract]` and `#[view]` type,
with its doc comments, is exported as JSON Schema to
`tools/dev-portal/contracts.json`.

- A contract change is made in `crates/contracts`, documented with `///` on
  the type and its fields. Run `pnpm docs:generate` (it runs
  `pnpm contracts:docs` first) and commit what it changes; CI fails when
  `contracts.json` is out of date.
- `crates/contracts/data/fixtures` is frozen test data, recorded from the
  former TypeScript implementation: `conformance.json` (every schema's
  verdicts), `constants.json` (long texts and tables, read at runtime),
  `prompts.json`, `harness-definitions.json` and the per-module answer files.
  Nothing regenerates them. A deliberate change to a text, table, verdict or
  prompt edits the fixture by hand in the same commit, and the Rust tests say
  which entries moved.
- Validated input is a `#[contract]` struct or enum: field rules
  (`trim`, `min`, `max`, `default`, `nullable`, …) give it a zod-compatible
  schema with zod's own issue messages; a `rest` field keeps unknown keys. Read models are `#[view]`.
- Long texts and tables (prompts, rules, skill packs) are read from the
  frozen constants, and the built-in plugins and layout from
  `workspace.defaults.json`, so they exist once. Harnesses are plugins: the
  contracts read them from `harnesses::set_harness_definitions` and compute
  nothing from them up front.
- In `apps/native`, contract logic comes from `autopilot-contracts`; `shared`
  keeps only presentation and the app's lenient read models.



Follow [`skills/pull-request/SKILL.md`](skills/pull-request/SKILL.md). The short
version:

- Your workstream branch is yours: use standard git on it (commit, merge the
  latest base in, rebase, reset, resolve conflicts). The platform keeps only
  what must go through it: do not push, do not change main or other branches,
  and do not open a pull request with `gh`/`glab`. The platform commits what
  you leave, pushes the branch and opens the PR.
- Start from the latest base. The platform creates each workstream from a fresh
  `origin/<base>` fetch; never start from a stale checkout or the primary
  repository.
- Give parallel subagents their own worktrees and branches under `.autopilot/`,
  never a shared checkout.
- Work is done only when the branch is on the remote, the PR is open against the
  correct base, and there are no merge conflicts. Record what you actually ran;
  an unrun check is not passing.

## Developer portal

The developer portal (`docs/portal/portal.json` lists its pages; the site is
`autopilot-web/apps/docs`, in the kadima-tech/autopilot-web monorepo) is
generated from and checked against this code.

- Adding, changing or removing an HTTP route: document it in its area's
  OpenAPI file in `docs/api` (parameters, body, every response) and exercise
  every documented response in that area's contract test in
  `tools/dev-portal/src/contract`. Adding a crate or package: give it a
  `description`. Adding a command, MCP tool or manifest field: document it with
  JSDoc where it is declared; that text is the reference.
- Then run `pnpm docs:generate` and commit what it writes. `pnpm docs:check`
  (CI runs it on every pull request) fails on stale generated pages and on
  portal pages that name a path, script or identifier that no longer exists.
- Never edit `docs/portal/reference/*.md` by hand. How it all works:
  `docs/portal/contributing-docs.md`.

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
  --exit-after-capture --capture-hidden [--screen … --workstream ws_…]` against a running
  `pnpm dev` stack (or `--api <url>`), then `autopilot image add`. No stack is
  running in an agent's run, so start your own: `PORT=3055
  DATA_DIR=.data-preview/<name> pnpm dev` in the background, create the data
  the screen needs through its API (`POST /api/commands`), capture with
  `--api http://127.0.0.1:3055`, then stop it and delete that data directory.
  A view that needs a live agent session can be rendered from a fixture
  instead, as `cargo run -p autopilot-chat --example transcript -- --capture
  <png>` does; `cargo run -p autopilot-ui --example gallery` shows
  the UI components. A capture that would be blank is an error (exit 1, no
  file), and a `capture note:` line on stderr says what the image does not
  show; put that in the caption. Never claim a screenshot is infeasible
  without trying this; if it truly fails, give the real error to
  `autopilot image unavailable`.
  Details: `docs/architecture/03-native-surfaces.md`.
- Server (Rust): `pnpm server:test`, `pnpm server:clippy`. The tests start
  the server, whose plugin host runs the built-in plugins on Node, so they
  need `pnpm install`.
  `server:test` and `contracts:test` use cargo-nextest when it is installed
  (`brew install cargo-nextest`): it runs the test binaries at once, about
  two minutes for the server instead of ten (`.config/nextest.toml`). One
  test file: `cargo nextest run -p autopilot-server --test parity_<area>`. A
  route the server owns exists only in Rust; the parity test holds it to the
  answers recorded in `apps/server/tests/fixtures/parity`. Changing what such
  a route answers on purpose: re-record (`PARITY_RECORD=rust cargo nextest
  run -p autopilot-server --test parity_<area>`) and review the fixture diff
  (`docs/server.md`, "Changing a route").
- Worker (Rust): `pnpm worker:test`, `pnpm worker:clippy`; `pnpm harnesses`
  shows what the worker detects on this machine. `pnpm dev` builds the worker
  before it starts it. What the native app and the worker both need from the
  OS (secure store, machine id) is in `crates/platform`.
- Docs: `pnpm docs:check`; after changing routes, commands, MCP tools, the
  plugin API or the workspace members, `pnpm docs:generate`
- Contracts: `pnpm contracts:test`, `pnpm contracts:clippy`; after a change
  to a shape the docs show, `pnpm docs:generate`
- Every Rust crate is in the root Cargo workspace (`Cargo.toml`); build output
  is in `target/`.
- Never commit runtime data (`.data/`, `.data-preview/`, `.data-native/`,
  `target/`). Preview stacks and database files stay local.
