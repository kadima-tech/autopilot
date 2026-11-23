# GitHub access for workers

A worker on a GitHub project is signed in to GitHub. It may use `gh`,
`gh api` and `git ls-remote` for anything the task needs. It needs no approval
rule for this: `bash:gh` and `bash:git ls-remote` are default rules. Autopilot
intercepts only the operations listed below.

The authoritative list is `GITHUB_INTERCEPTS` in
`packages/contracts/src/github-access.ts`. Each entry there carries its reason
(`why`) and the commands it matches (`examples`), and those examples are the
table's own tests in TypeScript and in Rust (`crates/contracts/src/github_access.rs`
reads the same table from `constants.json`). This page explains the model and
summarises the list. When the two differ, the table is right.

## How a call is decided

A harness that routes tool calls through Autopilot (the Claude harness, through
`autopilot approval hook`) sends each shell command to
`CommandService.requestToolApproval`. The command is parsed into the commands
it runs. Wrappers such as `env`, `timeout` and `xargs` are removed, a
`sh -c '…'` script is read as its own commands, `git`'s global options
(`-C`, `-c`) and `gh`'s `--repo` are dropped, and a command with a
substitution is also scanned word by word. Each command is then checked
against the table in order, and the first matching entry decides:

| Handling   | What happens | Auto-approve | Always allow |
| ---------- | ------------ | ------------ | ------------ |
| `platform` | The call is refused. The agent is told why and what to do instead. No approval is created. | does not apply | does not apply |
| `approval` | A `tool` approval is requested with `alwaysAsk: true` and no rule. Approving allows that one call. | does not apply; switching auto-approve on does not release it | not offered |
| `allow`    | A carve-out from a broader entry below it. | n/a | n/a |
| no match   | Allowed by the `bash:gh` default rule. | n/a | n/a |

When a compound command contains both kinds, `platform` wins.

All other shell commands go through the existing rules: the defaults, the
playbook and "Always allow", or auto-approve.

## The intercepted operations

### Routed through the platform (`platform`)

The platform performs these and records them, so a run doing them itself would
bypass that record.

| Operation | Why | Instead |
| --- | --- | --- |
| `gh pr create`, `gh api POST repos/…/pulls` | The platform opens the workstream's pull request and tracks it from then on. | `autopilot pr open` |
| `gh pr merge`, `gh api PUT …/pulls/N/merge` | Merging is the user's decision, taken with Merge pull request in Autopilot, which also records it. | Say in the summary that the PR is ready to merge. |
| `gh pr checkout` | The worktree's branch belongs to the platform. | `gh pr view` / `gh pr diff` |
| `git push` (plain), `gh api` writes to `git/refs` or `merges` | The platform pushes the run's branch when the run ends and records what it pushed. | Leave the change in the working tree. |

### Always ask the user (`approval`)

These are destructive or irreversible, or they change settings, secrets,
permissions or the account.

| Operation | Why |
| --- | --- |
| `git push --force` / `-f` / `--force-with-lease` / `+ref` / `--mirror` | A force push rewrites published history. It covers every branch, not only the default branch, because the table cannot know which branch is the default. |
| `git push --delete` / `-d` / `:ref` / `--prune` | Deleting a remote branch or tag is irreversible. |
| `gh … delete`, `gh … delete-asset` (any group) | Deleting a repository, release, branch, issue, run, cache, label, key or gist is irreversible. |
| `gh pr close` | Changes the state the platform tracks for its workstream. |
| `gh repo sync` | Can reset a branch, discarding commits. |
| `gh repo create` | Publishes a new repository with a visibility the user should choose. |
| `gh repo edit` / `rename` / `archive` / `unarchive` | Changes the repository's settings, name or availability. |
| `gh repo deploy-key add/delete`, `gh ssh-key add`, `gh gpg-key add` | Keys grant lasting access. |
| `gh secret set/remove`, `gh variable set` | Configure what CI and deployments run with. |
| `gh workflow enable/disable` | Changes which CI runs for everyone. |
| `gh auth …` (except `gh auth status`) | Prints the credential or changes the machine's login. |
| `gh config`/`alias`/`extension` changes | Change the machine's `gh` setup outside the worktree, or install code. |
| `gh api` with `DELETE` | Irreversible. |
| `gh api` writes to repository settings, collaborators, branch protection, rulesets, hooks, keys, environments, secrets, variables, Actions permissions, invitations, pages, transfer, org settings and members, or repository creation | Settings, secrets, permissions and access. |
| `gh api graphql` mutations | A mutation can do anything the token can, and Autopilot cannot tell which. |

## Credentials

A run gets the project's GitHub token as before: `AUTOPILOT_GITHUB_TOKEN`
plus a per-command git credential helper (`githubGitEnv` in
`plugins/github/forge-git-auth.ts`). It now also gets `GH_TOKEN`, set to the
same value, so `gh` acts as the project's GitHub connection rather than as
whatever account the machine's `gh` is logged in to. This adds no credential.
The worker redacts every value of the forge credential from the run's output.

## The `gh` binary

A run holding `GH_TOKEN` needs `gh` on its PATH, or the access above is
unusable. Without it, the agent either gave up ("this run isn't allowed to
contact GitHub") or tried to download it with commands that each waited for an
approval. So when a run holds `GH_TOKEN` and no `gh` is on its PATH, the worker
installs the GitHub CLI into the repository's toolchain home
(`$AUTOPILOT_TOOLCHAIN_HOME/bin`, which is already on the run's PATH) before the
harness starts (`apps/worker/kit/src/gh_cli.rs`):

- The release is pinned (`GH_VERSION`). Its archive must match the SHA-256
  recorded beside it, or it is never unpacked. The download is public and
  sends no credential.
- It installs once per repository: later runs find it on PATH. A `gh` the
  machine already has is always used as it is.
- A failure (no network, an unsupported platform) only adds a progress line to
  the run. The run rules' "Missing tools" paragraph still applies.

When you change `GH_VERSION`, copy the archives' checksums from that release's
`gh_<version>_checksums.txt` and run
`cargo test -p autopilot-worker-kit gh_cli -- --include-ignored`. That test
downloads the real archive for your platform.

## Limits

- Interception reads the commands an agent asks to run. It is a guardrail, not
  a security boundary. A program that calls the GitHub API with the token
  itself (for example `curl`) is subject only to the ordinary approval rules.
- Only harnesses that route tool calls through Autopilot are intercepted. The
  others learn the same boundary from the run rules (`AUTOPILOT_RULES`).
- The run rules still give the local repository to the platform. A run does not
  commit, fetch, merge or switch branches in its worktree.
