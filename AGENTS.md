# Agent instructions

## Client direction

The native Rust app in `apps/native` (`pnpm native`) is the only client. The
TypeScript workbench and the Electron and Tauri shells have been removed. The
API, worker and contracts remain shared, so a feature that needs new
control-plane data adds it there and consumes it from native.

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

## Contracts: TypeScript and Rust

`packages/contracts` (TypeScript) and `crates/contracts` (Rust,
`autopilot-contracts`) are the same contract in two languages until the API
and the worker move to Rust; then the TypeScript package goes. Rust code uses
the crate, never a copy of a contract type or rule.

- A change to a contract changes both in the same commit. TypeScript is the
  source of the generated fixtures in `packages/contracts/src/fixtures`:
  `conformance.json` (every zod schema's verdicts), `constants.json`,
  `prompts.json` and `harness-definitions.json`. Regenerate them with
  `pnpm --filter @autopilot/contracts fixtures`; the TypeScript tests fail when
  one is stale and the Rust tests fail when the Rust answers differently.
- Validated input is a `#[contract]` struct or enum: field rules
  (`trim`, `min`, `max`, `default`, `nullable`, …) give it a zod-compatible
  schema with zod's own issue messages. Read models are `#[view]`.
- Long texts and tables (prompts, rules, skill packs, harness definitions) are
  read from the generated fixtures, so they exist once.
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
- Contracts (Rust): `pnpm contracts:test`, `pnpm contracts:clippy`; after a
  contract change, `pnpm --filter @autopilot/contracts fixtures`
- Every Rust crate is in the root Cargo workspace (`Cargo.toml`); build output
  is in `target/`.
- Never commit runtime data (`.data/`, `.data-preview/`, `.data-native/`,
  `target/`). Preview stacks and database files stay local.
