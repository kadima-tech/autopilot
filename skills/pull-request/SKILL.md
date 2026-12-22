---
name: pull-request
description: Autopilot's harness-neutral contract for work branches, worktrees and pull requests.
---

# Pull request skill

How an Autopilot run turns its work into a pull request. It is harness-neutral:
every harness receives it.

## Your branch

The workstream's branch is yours: commit, fetch, merge the latest base in
(`git fetch origin <base>`, then `git merge origin/<base>`), rebase, reset. The
platform created it from the latest base. One workstream is one branch and one
pull request; independent work gets a workstream of its own.

Sub-agents get their own worktree and branch, never a shared checkout:

    git worktree add .autopilot/worktrees/<name> -b sub/<name> HEAD

Bring their results into your branch and remove the worktrees when you are
done. The git stash is shared by every worktree of the repository, so park
work in a temporary commit instead.

## Verify

Run the checks the repository defines (tests, typecheck, lint, build) and
record the exact command and its result; a check you did not run is not
passing. Add tests for new behaviour, and give a bug fix a test that fails
before it. Before you finish, check that the branch still merges cleanly:

    git fetch origin <base> && git merge-tree --write-tree HEAD origin/<base>

Exit 1 means the pull request would conflict: merge the base in, then rerun
the affected checks.

## Hand off

When the run ends, the platform commits what you leave, pushes the branch and
opens or updates the pull request. Give it the title and description as your
last step:

    autopilot pr open --title "<concise title>" --body "<what changed and why>"

The title is imperative, at most 72 characters, and names the outcome. The
body says what changed, why, how you verified it (command - result) and what
risk remains. Describe only what you changed and verified. The platform
reports the pull request URL once it is open.
