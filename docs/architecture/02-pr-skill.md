# The pull request skill

M1 built the branch and worktree spine, but said nothing about what an agent is
expected to do with it. This is the missing contract: the rules every harness
receives before it starts work, and the definition of done the platform can hold
it to.

The contract is harness-neutral on purpose. Claude Code, Codex, OpenCode, Grok,
Antigravity and DSH get the same text in their prompt, and the same text is
checked in as [`skills/pull-request/SKILL.md`](../../skills/pull-request/SKILL.md)
for humans and tools that discover repository instructions.

## What we learned from existing workflows

| Source | What it gets right | What we adopted |
|---|---|---|
| [Conductor — workflow](https://www.conductor.build/docs/concepts/workflow) and [git worktrees](https://www.conductor.build/docs/concepts/git-worktrees) | The workspace is the unit of delegation; the branch and PR are the unit of integration. One worktree per workspace, one branch per worktree. Review checks are a gate, not a formality. | Worktree isolation, one branch per workstream, conflicts resolved before merge, merge only when checks are green and comments are resolved. |
| [Conductor — parallel agents](https://www.conductor.build/docs/concepts/parallel-agents) | Separate workspaces for independent work; one workspace for work that must share a branch and code state. Two agents must never share a checkout. | Independent tasks get their own workstream; subagents get their own worktree and branch, and never share one. |
| [ChatGPT — issue to tested PR](https://learn.chatgpt.com/use-cases/issue-to-tested-pr) | Acceptance evidence, an explicit baseline, and the rule that an unrun check is not a passing check. A PR description should carry what changed, why, how it was verified and what risk remains. | The evidence section of the PR body, the "never call an unrun check passing" rule, and honest blocked hand-offs. |
| [open-pr skill](https://github.com/markusneusinger/anyplot/blob/10c96bbde7f62eaff6c422f111771fd4ecbd77e0/.claude/skills/open-pr/SKILL.md) | Done means an open, green, review-clean PR, not a compiling branch. Local gates run before the PR opens. The agent does not merge itself. | The definition-of-done checklist, pre-hand-off verification, and the absolute no-self-merge rule. |

## The contract

The full text lives in
[`packages/contracts/src/pr-skill.ts`](../../packages/contracts/src/pr-skill.ts).
In short:

1. **The platform owns git.** Agents do not commit, push, rebase, force-push or
   call `gh`/`glab`. The platform commits the worktree, pushes the branch and
   opens the PR.
2. **Start from the latest base.** New workstreams are created from a freshly
   fetched `origin/<base>` when a remote exists, not from the mirror's stale
   local branch (a local mirror uses its own base branch).
3. **Parallel work gets a worktree.** Subagents get their own branch and
   worktree under `.autopilot/`, which is excluded from the commit. No shared
   checkout, no two agents on one branch.
4. **Verify before hand-off.** Run the repository's real checks and record the
   commands and results. A check that did not run is not passing.
5. **Write the PR.** Imperative title, and a body with what changed, why,
   verification and remaining risk. No generated-with attribution.
6. **Done means on the remote, open and conflict-free.** Green checks or
   explained pre-existing failures, a correct base, no conflicts, no secrets.
   Merging is a human decision.

## Fresh base, not stale history

`task.create` only records the workstream, task and run, and returns. The
repository is prepared right after, outside the request
(`CommandService.prepareWorkstream`): the mirror is ensured, the real base is
fetched and the workstream branch is created from it. The checkout itself is
added when a run is leased (`RepoManager.resetTo`).

```
mirror (bare) ──fetch──> refs/remotes/origin/main
                              │
                              └── update-ref refs/heads/agent/<slug>-<id>  (workstream branch)
                                            │
                                            └── worktree add, at lease time
```

* While preparation runs the workstream has `repo_ready = false` and its runs
  stay `queued` without being leased. A restart, or a later run queued on a
  workstream whose preparation failed, starts it again (`preparePending`).
* `baseRefFor()` decides between `refs/remotes/origin/<base>` (remote) and
  `refs/heads/<base>` (local mirror). The remote case is only used after
  `fetchBase()` succeeds.
* If the clone or the fetch fails, the queued run fails with the underlying
  error (`run.failed` on the workstream). It is better to fail than to start
  work on history the reviewer cannot see. Clones and fetches are stopped after
  30 minutes.
* Run worktrees still fork from the workstream branch. That is what keeps the
  PR a single clean branch even when several runs overlap.
* `workstream.openChange` fetches the base again and runs a `git merge-tree`
  check (git 2.38+) before pushing. A conflicting branch is refused with a clear
  message instead of being presented as an open PR.

## How the contract reaches an agent

```
packages/contracts/src/pr-skill.ts   PULL_REQUEST_SKILL + composeAgentPrompt()
                │
                ▼
workers/runtime-agent/adapters/shared.ts   buildPrompt(ctx)
                │
                ├── Claude Code        (claude -p <prompt>)
                ├── Codex              (codex exec <prompt>)
                ├── OpenCode           (opencode run <prompt>)
                ├── Grok               (grok -p <prompt>)
                ├── Antigravity        (agy -p <prompt>)
                └── DSH                (dsh headless <prompt>)
```

The prompt pins the worktree, run branch, workstream branch and target base
before the contract. That matters because the most common agent mistake is not
"forgot the PR rules" — it is "worked in the wrong checkout".

The scripted adapter is deliberately exempt: it is the platform's deterministic
test double, not an LLM, and it performs its own commit as part of the test.

## Tests

* `apps/api/src/domain/pr-skill.test.ts` composes the prompt, asserts the
  workspace facts and the non-negotiable rules, and fails if the checked-in
  `SKILL.md` drifts from `PULL_REQUEST_SKILL`.
* `apps/api/src/domain/repo-manager.test.ts` covers the base-ref choice for
  remote, custom-default and local repositories.

## Still open

* The platform cannot yet see the provider's CI state at the moment the run
  ends. CI is watched after the PR exists; the agent's job is to run the local
  gates and report them honestly.
* If the base moves during a long run, the agent can detect the conflict with
  `git merge-tree`, but resolving it still means editing the working tree. A
  platform-side "rebase before opening" step is the natural follow-up.
