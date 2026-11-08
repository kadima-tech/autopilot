# Agent instructions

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
- Run: `pnpm dev` (api, worker and web; the workbench is on `127.0.0.1:5180`)
