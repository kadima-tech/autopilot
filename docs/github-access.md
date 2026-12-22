# GitHub access for workers

A worker on a GitHub project is signed in to GitHub. It may use `gh`,
`gh api` and `git ls-remote` for anything the task needs. It needs no approval
rule for this: `bash:gh` and `bash:git ls-remote` are default rules. Nothing
is intercepted unless the project turned on Guardrails
([What agents may run](agent-permissions.md)); with Guardrails on, Autopilot
intercepts only the operations listed below.

The authoritative list is `GITHUB_INTERCEPTS` in
`crates/contracts/data/fixtures/constants.json`, read by
`crates/contracts/src/github_access.rs`. Each entry carries its reason
(`why`) and the commands it matches (`examples`), and those examples are the
table's own tests. This page explains the model and
summarises the list. When the two differ, the table is right.

## How a call is decided

A harness that routes tool calls through Autopilot (the Claude harness, through
`autopilot approval hook`) sends each shell command to
`tool_approvals::request_tool_approval`. The command is parsed into the commands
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

Every other shell command runs without asking unless it is one of the
restricted operations in [What agents may run](agent-permissions.md).

## Repositories outside the project

The run's GitHub sign-in reaches every repository the connection can, not
only the project's. A run may read any of them, for example to follow the
conventions of a sibling repository: `gh repo clone`, `git clone`, `gh api`
reads, `gh … view`/`list`/`diff`. It works only in the project's own
repositories (`repos.remote_url`). Before the table below is consulted,
`github_repository_writes` (`github_repository_writes` in Rust) names the GitHub
repositories a command would change, and the server's tool approval
(`apps/server/src/domain/tool_approvals.rs`) refuses a command that would
change one outside the project, whatever auto-approve or an approval says
(`apps/server/tests/unlinked_repositories.rs`):

- a write through `gh api` (`POST`, `PUT`, `PATCH`, `DELETE`) under
  `repos/<owner>/<name>/…`, such as `contents` (a commit), `git/commits`,
  `git/refs`, `pulls` or `releases`;
- a GraphQL mutation that names `repositoryNameWithOwner`
  (`createCommitOnBranch`);
- a `gh` command given `--repo`/`-R` that is not a read (`pr create`,
  `pr merge`, `pr comment`, `release create`, `workflow run`, …), and
  `gh repo edit`/`archive`/`unarchive`/`delete`/`sync` of a named repository;
- `git push` to a github.com URL.

Issues are not work in the repository, so `gh issue …` and `gh api` writes
under `repos/<owner>/<name>/issues` are left to the table. The run is told:
`` Autopilot does not let a run change `owner/name`: it is not one of this
project's repositories. `` followed by what it may do instead. The
repositories of the project keep the behaviour described below.

Only a repository the command names is known. A push from a clone of another
repository through its remote's name (`git push origin`) is still caught by
the table (a plain push is refused, a force push asks), and a GraphQL mutation
that names the repository only by node id asks, as every mutation does.

## The intercepted operations

### Routed through the platform (`platform`)

The platform performs these and records them, so a run doing them itself would
bypass that record.

| Operation | Why | Instead |
| --- | --- | --- |
| `git push` naming `main` or `master` (`origin main`, `HEAD:main`, `+main`, `:main`, also forced or deleting) | A workstream never changes main directly: main changes only through the workstream's pull request, which the user reviews and merges. | Commit on the run's own branch (merging main into it is fine); the platform pushes it and opens the pull request. |
| `gh pr create`, `gh api POST repos/…/pulls` | The platform opens the workstream's pull request and tracks it from then on. | `autopilot pr open` |
| `gh pr merge`, `gh api PUT …/pulls/N/merge` | Merging is the user's decision, taken with Merge pull request in Autopilot, which also records it. | Say in the summary that the PR is ready to merge. |
| `gh pr checkout` | The worktree's branch belongs to the platform. | `gh pr view` / `gh pr diff` |
| `git push` (plain), `gh api` writes to `git/refs` or `merges` | The platform pushes the run's branch when the run ends, leased on the head it fetched, and records what it pushed. A push from the run would make that lease fail and bypass the record. | Commit on the run's branch, or leave the change in the working tree. |

### Always ask the user (`approval`)

These are destructive or irreversible, or they change settings, secrets,
permissions or the account.

| Operation | Why |
| --- | --- |
| `git push --force` / `-f` / `--force-with-lease` / `+ref` / `--mirror` | A force push rewrites published history. A force push naming `main`/`master` is refused by the entry above; other branches ask, because the table cannot know a project's own base branch. |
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
plus a per-command git credential helper (`github_git_env` in
`apps/server/src/plugins/github/forge.rs`). It now also gets `GH_TOKEN`, set to the
same value, so `gh` acts as the project's GitHub connection rather than as
whatever account the machine's `gh` is logged in to. This adds no credential.
The worker redacts every value of the forge credential from the run's output.

### Private packages (GitHub Packages)

The same token installs private npm packages from GitHub Packages. The run
also gets `npm_config_//npm.pkg.github.com/:_authToken`, which npm and pnpm
read as that registry's token. The name carries the host, so the token is sent
to `npm.pkg.github.com` and to no other registry. Nothing is written to a file
and the agent needs to do nothing.

- The connection asks GitHub for `read:packages` (with `repo` and
  `workflow`). It is read only. A connection made before this scope was
  requested gets a 401 from the registry until GitHub is reconnected in the app:
  a token refresh keeps the scopes the connection was first granted. The
  connection's `oauthMissingScopes` (and `missingScopes` on the shared
  account's status) lists the requested scopes it lacks, and the GitHub panel
  shows a warning with the reconnect action.
  The run rules tell the agent to report that and not to ask for a token.
- The repository still names the registry for its scope, usually in a
  tracked `.npmrc` (`@acme:registry=https://npm.pkg.github.com`). A project
  `.npmrc` wins over the environment. When it reads the token from its own
  variable (`//npm.pkg.github.com/:_authToken=${NPM_TOKEN}`), the run rules
  tell the agent to set that variable to `$AUTOPILOT_GITHUB_TOKEN` on the
  install command.
- Yarn Berry reads `.yarnrc.yml`, not `npm_config_*`, and is not covered.
- A token from `GITHUB_TOKEN`, `GH_TOKEN` or the `gh` CLI is used as it is.
  It installs packages only if it has `read:packages`.

## Git on the run's own branch

The workstream branch checked out in a run's worktree is the run's own. A run
uses standard git on it: add, commit, amend, fetch, pull, merge (including
merging the latest base into a stale branch, with a real two-parent merge
commit), rebase, cherry-pick, revert, reset, restore, resolving conflicts and
moving the branch's head. These are default approval rules
(`DEFAULT_TOOL_APPROVAL_RULES`), so they never wait for the user.

When the run ends, the platform commits whatever is left uncommitted (a merge
left staged is committed with both parents) and pushes the branch's head: to
the forge with `--force-with-lease` on the head it fetched, so a rebase or
reset of the run's own branch is pushed too, while a branch someone else moved
meanwhile is not overwritten. A workstream without a forge integrates the run's
head into its home branch: a fast-forward, or, when the run rewrote its branch,
the run's head, keeping the replaced head under `refs/autopilot/replaced/`.

What remains with the platform, and why:

| Restriction | Why |
| --- | --- |
| No `git push` from a run | The platform pushes the run's branch, leased on the head it fetched, and records what it pushed (above). |
| No change to main (the base branch) or other branches, and the run stays on its branch | Main changes only through the reviewed pull request; other branches belong to other workstreams; the platform pushes the worktree's `HEAD` as the run's branch. A push naming `main`/`master` is refused with that reason. |
| No opening, merging or checking out a pull request with `gh`/`glab` | The platform opens and tracks the workstream's pull request (`autopilot pr open`), and merging is the user's decision. |
| No `git stash` | The stash is one ref shared by every worktree of the repository cache, so runs could take each other's entries. A temporary commit does the same job. |
| `git checkout`, `git switch`, `git branch`, `git tag`, `git update-ref`, `git worktree` are not default rules | They can move another branch or switch the run off its own; they still run with an approval or auto-approve. |

## Limits

- Interception reads the commands an agent asks to run. It is a guardrail, not
  a security boundary. A program that calls the GitHub API with the token
  itself (for example `curl`) is subject only to the ordinary approval rules.
- Only harnesses that route tool calls through Autopilot are intercepted, and
  only when Guardrails are on.
- The table recognises `main` and `master` by name. A project whose base
  branch has another name is protected by the plain `git push` entry, whose
  message does not name the base branch.
