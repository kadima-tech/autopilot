# Agent instructions

## Client direction

The native Rust app in `apps/native` (`pnpm native`) is the only client. The
TypeScript workbench has been removed. The Electron desktop shell
(`apps/desktop`) and the Tauri shell (`apps/tauri`) are deprecated and are kept
only for a separate removal decision; they depended on the removed workbench
and are not a place for new work. Do not add new user-facing functionality,
screens or controls to them. The API, worker and `packages/contracts` remain
shared, so a feature that needs new control-plane data adds it there and
consumes it from native. Do not delete or rewrite a deprecated client unless
the task explicitly asks for that.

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
  `autopilot_kit::tracker_panel`. `apps/api` and `workers` never import from
  `plugins/`: they reach a tracker or forge through its registry
  (`apps/api/src/domain/trackers.ts`, `apps/api/src/domain/providers`), and
  never branch on a tracker's or forge's name. A plugin may import from
  `apps/api`. Tests that need a tracker or forge in effect call
  `startBuiltinPlugins`.
- Harnesses live in `plugins/harness-*`, one folder per harness: `definition.ts`
  (data), `module.ts` and `adapter.ts` (the worker's code), `server.ts` and
  `worker.ts` (what registers them). Shared code never names a harness; it
  reads the registry (`HARNESS_DEFINITIONS` and the functions beside it in
  `packages/contracts/src/harnesses`, `workerHarness` on the worker). A
  harness plugin imports the worker's helpers but never another harness
  plugin. Tests get the built-in harnesses from the preload each package's
  `test` script names.
- A view in `apps/native` is a plugin contribution. The host window knows no
  view by type: do not add a per-view field, match or call to it. Views reach
  each other through intents. See `docs/architecture/06-plugin-architecture.md`.
- When you find two implementations of the same thing, consolidate them into
  one in the same change and delete the other, rather than adding a third.
- In `apps/native`, pure logic (rules, payloads, wording, parsing) lives in
  `autopilot-shared` with unit tests; GPUI code only renders it. A port of a
  `packages/contracts` helper exists once, in `shared`, and keeps the
  contract's tests.

## Git and pull requests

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
- Screenshots of the native app are feasible, headless-friendly and need no
  Screen Recording permission (macOS lets a process read its own window). Run
  `pnpm native -- --capture /abs/shot.png --capture-delay-ms 4000
  --exit-after-capture [--screen … --workstream ws_…]` against a running
  `pnpm dev` stack (or `--api <url>`), then `autopilot image add`. Without a
  stack, `cargo run -p autopilot-ui --example gallery` in `apps/native` shows
  the UI components. Never claim a screenshot is infeasible without trying
  this; if it truly fails, give the real error to `autopilot image unavailable`.
  Details: `docs/architecture/03-native-surfaces.md`.
- Never commit runtime data (`.data/`, `.data-preview/`, `.data-native/`,
  `apps/native/target/`). Preview stacks and database files stay local.
