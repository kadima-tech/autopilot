# What agents may run

Autopilot supports agents in their work instead of restricting them. A run
in any workstream (engineering, review, discovery, investigation, a PM's
breakout) runs what it needs without asking: builds and test suites, process,
port and file inspection (`ps`, `lsof`, `sed`, `grep`), local servers and a
preview stack, and installs into its workspace or `$AUTOPILOT_TOOLCHAIN_HOME`.
Only the operations listed below are restricted. This follows the model of
tools such as Conductor: agents run with approvals off in an isolated
workspace (a git worktree per workstream), and only risky operations are held
back.

A tool that is not installed never blocks a run by itself. The worker puts a
`gh` bootstrap in `$AUTOPILOT_TOOLCHAIN_HOME/bin`
(`apps/worker/kit/src/tools/gh-bootstrap.sh`): on a computer without gh, its
first call downloads the official release, checks its SHA-256 and unpacks it
there, with no sudo and nothing machine-wide. Other tools the agent installs
the same way. `autopilot discovery record` refuses a `blocked` record whose
missing access is only a missing CLI, unless `installAttempt` says what was
tried and why it failed; a tool that then needs a credential is blocked on
that credential.

The list guards against mistakes. It is not a sandbox: a script or a
substitution can hide a command from it. The boundary is the run's workspace,
and OpenShell where a project turns it on.

The authoritative list is `restricted_operations()` in
`crates/contracts/src/restricted_operations.rs`. Each rule carries its
reason, an alternative route, and example commands that the rule's tests
refuse. The module's tests also fail when this page leaves out a rule or its
reason.

## How a call is decided

The Claude harness sends each tool call to the control plane through
`autopilot approval hook`, together with the run's workspace, its current
folder and the extra folders it may write to (temporary files and
`$AUTOPILOT_TOOLCHAIN_HOME`). `tool_approvals::request_tool_approval` then
decides, in this order:

1. A write to a GitHub repository outside the project is refused
   (see [GitHub access for workers](github-access.md)).
2. An intercepted GitHub operation is refused (pushing, opening or merging a
   pull request: the platform does those) or asks the user every time
   (force push, deleting, changing repository settings, secrets or keys).
   A review or discovery turn has nobody to ask, so its call is refused.
3. A restricted operation below is refused. The refusal names the rule, says
   why, and gives another route.
4. Every other shell command, `WebFetch` and `WebSearch` is allowed.
5. An MCP tool still follows the project's tool rules, auto-approve and
   "Always allow"; the user approves anything else once per run.

Codex runs in its own `workspace-write` sandbox with approvals off. That
sandbox already keeps writes inside the workspace.

A refusal is not a failure of the run's work. A review is not reported
blocked because a command was refused: it takes another route and reports
`blocked` only when access it needs (a computer, a credential, a service) is
missing.

## Restricted operations

| Rule | What it restricts | Why |
| ---- | ----------------- | --- |
| `elevated-privileges` | Running as another user or as root (`sudo`, `doas`, `su`). | sudo, doas and su act on the whole computer with nobody there to enter a password, and what they change outlives the run |
| `machine-wide-install` | Installing or removing software for the whole computer (`brew install`, `apt-get install`, `npm install -g`, `pip install --user`, `softwareupdate`). | a system or global package manager changes the computer every other project and the user's own shell use |
| `write-outside-workspace` | Writing or deleting files outside the workspace (`rm`, `mv`, `cp`, `touch`, `sed -i`, a `>` redirect to such a path, also after `cd`). | files outside the run's checkout, the temporary folder and $AUTOPILOT_TOOLCHAIN_HOME belong to the user or to other runs, and nothing reviews or reverts a change there |
| `machine-destructive` | Erasing disks or shutting the computer down (`diskutil erase…`, `dd of=/dev/…`, `mkfs`, `shutdown`, `reboot`). | erasing or repartitioning a disk and stopping the computer cannot be undone and stop every run on it |
| `credential-access` | Reading stored credentials (`security find-generic-password`, `~/.ssh`, `~/.aws`, `gcloud auth print-access-token`, `op read`). | keychains, SSH keys, cloud and registry tokens are the user's own logins; a run gets credentials only through Autopilot so the user sees and approves each one |
| `production-change` | Changing a live system or publishing (`kubectl apply`, `terraform apply`, `vercel deploy`, a writing `aws`/`gcloud`/`az` command, `npm publish`, `cargo publish`, `docker push`). | a deploy, a cloud or cluster change and a package publish reach people outside the run; the user approves each one |
| `read-only-run-writes` | For review, discovery and investigation runs only: git commands other than reads and `fetch`/`clone`, and `gh` writes. | review, discovery and investigation runs report what they find; a commit, branch change or forge write would change the work they judge or start work nobody asked for |

Alongside this list, the GitHub intercepts keep pushing to `main`, merging,
opening pull requests and marking them ready with the platform. The user keeps
approving merges, deploys and credential entry.

An engineering run uses standard git freely on its own branch (commit, merge,
rebase, reset). Investigation runs keep their guarantees: they have no branch
and no change request, and their writes to a live system ask the user each
time.

## Access to a computer

Investigating on a computer asks the user once, when the run requests the
target (`autopilot investigate request`). The approval covers what that access
implies: in the default mode, `autopilot investigate run` and `read` on the
approved target run without asking again. The restricted operations above
still apply, and so do the project's deny rules. On a live system reached
through an environment grant, reads run without asking and each write still
asks. Each of the user's own logins (`aws`, `gcloud`, `kubectl`, …) asks the
first time it is used on that computer. A project that wants every command
approved chooses Ask mode in Settings › Access.
