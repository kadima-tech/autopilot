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
  `shared` for pure logic, `ui` for components, `chat` for the chat) and
  extend it rather than adding a parallel version.
- When you find two implementations of the same thing, consolidate them into
  one in the same change and delete the other, rather than adding a third.
- In `apps/native`, pure logic (rules, payloads, wording, parsing) lives in
  `autopilot-shared` with unit tests; GPUI code only renders it. A port of a
  `packages/contracts` helper exists once, in `shared`, and keeps the
  contract's tests.

## Code structure: one implementation, reused

- Never duplicate logic. The moment the same function, rule, payload, wording
  or UI pattern is needed in a second place, extract it into a shared module
  and make both callers use it. Copying it a second time is never acceptable.
- Look before you write: search for an existing module (in `apps/native`:
  `shared` for pure logic, `ui` for components, `chat` for the chat) and
  extend it rather than adding a parallel version.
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
- Never commit runtime data (`.data/`, `.data-preview/`, `.data-native/`,
  `apps/native/target/`). Preview stacks and database files stay local.
