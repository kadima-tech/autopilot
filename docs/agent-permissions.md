# What agents may run

Autopilot is a toolset for the agent, not a cage around it. Every agent
(engineering, review, discovery, investigation, a PM and its breakouts,
design, canvas, the supervisor) runs with its harness's full access by
default: Claude Code in `bypassPermissions`, Codex and DSH in
`danger-full-access`, the others in their own approve-everything modes. No
call goes through the control plane first, so a shell command never waits on
or fails because of an unreachable server. A harness profile that sets its own
permission mode or sandbox keeps it.

The harness also runs with the user's own configuration, as it would in their
terminal: its own config directory (`~/.claude`, `~/.codex`, `~/.grok`, …)
with their skills, agents, plugins, settings and MCP servers, and the worker's
environment (cloud CLI profiles, `KUBECONFIG`, the SSH agent, API keys of
other tools). The project's MCP servers that the agent's role may use are added
alongside the user's own, which every role keeps ([MCP servers by role](mcp.md#the-projects-servers-by-role)).
The worker keeps back only its own configuration (`AUTOPILOT_*`,
`RUNTIME_*`, `CONTROL_URL`, `DATA_DIR`, `PORT`) and the harnesses' sign-in
variables, which each run gets from the account the platform chose for it. A
run that brings its own credential (a vault key or broker billing) gets a
per-workstream directory linking everything in the user's config except the
sign-in files.

What the platform still gates is what it owns: revealing vault secrets,
environment grants and live-system writes, credential files, merges, and
access to another computer. That is access control on platform resources, not
a filter on what the agent runs.

No role is held back from the platform's own tools either. Every built-in tool
is granted to every role (an operator can still revoke a grant; the token of a
review, discovery or breakout turn has [its own short list](mcp.md#run-and-device-tokens-and-the-ap-command)), the PM, its
breakouts and the canvas share every planning tool, and release and canvas
runs commit and push like any other run. A review node turn has the same
full access on its own branch (`review/<turn>`, started from the pull
request's head in its own worktree), so it never pushes to the pull request it
judges. What it commits is offered back to the engineer as a suggestion (a
comment on the pull request, a workstream note and, on a request for changes,
the comments sent back to engineering), never applied. The review records the
commit it checked out and merges only that one: the merge is refused when the
forge's head differs, and the forge is asked to merge that exact sha.

## Guardrails (opt-in)

A project, or the global harness defaults, can turn on **Guardrails**
(`guardrails: true` in the configuration; Settings › Harness in the app).
Only then does a run get an approval endpoint (`tools.approvalUrl` on its
lease), Claude Code start in `acceptEdits` with the `autopilot approval hook`
on its shell, web and MCP calls, and Codex and DSH start in their own
`workspace-write` sandboxes. Everything below this section describes
Guardrails. If the hook cannot reach the control plane, it lets the call
through rather than fail closed.

A tool that is not installed never blocks a run by itself. The worker puts a
`gh` bootstrap in `$AUTOPILOT_TOOLCHAIN_HOME/bin`
(`apps/worker/kit/src/tools/gh-bootstrap.sh`): on a computer without gh, its
first call downloads the official release, checks its SHA-256 and unpacks it
there, with no sudo and nothing machine-wide. Other tools the agent installs
the same way. `autopilot discovery record` refuses a `blocked` record whose
missing access is only a missing CLI, unless `installAttempt` says what was
tried and why it failed; a tool that then needs a credential is blocked on
that credential.

Under Guardrails, the list guards against mistakes. It is not a sandbox: a
script or a substitution can hide a command from it.

The authoritative list is `restricted_operations()` in
`crates/contracts/src/restricted_operations.rs`. Each rule carries its
reason, an alternative route, and example commands that the rule's tests
refuse. The module's tests also fail when this page leaves out a rule or its
reason.

## How a call is decided under Guardrails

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

Under Guardrails, Codex runs in its own `workspace-write` sandbox with
approvals off. That sandbox already keeps writes inside the workspace.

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
