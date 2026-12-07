# Agents investigate what the user is seeing

> **Status:** proposal, 2026-11-23. Step 3 (§3.4) is implemented: on a bug
> ticket (a tracker label naming a bug, or a report filed from the app)
> discovery refuses a recommendation without a `reproduction` (how, target,
> command, the output that showed the failure); when it cannot reproduce, it
> records `blocked` with the missing access, the needs-you item.
> `autopilot pr open --reproduced …` must carry the same reproduction's output
> after the change, and the pull request gains its before and after
> (`packages/contracts/src/discovery.ts`, `apps/plugin-host/src/domain/discovery.ts`).
> The "platform before user" rule is in AGENTS.md and the run rules. Step 2 (§3.3) is implemented: a report
> names the computer (machine id and its runtime), a report from a failed
> call carries that call with a symptom key, and a follow-up links the earlier
> issues and their pull requests (reproductions follow with step 3). Step 1
> (§3.1, §3.2, §5) is implemented for computers and apps on them:
> `autopilot investigate targets|request|read|run|watch|output|stop`
> (`packages/contracts/src/investigate.ts` and its Rust port decide each call;
> `apps/plugin-host/src/domain/investigate.ts` keeps targets, rules and watches; the
> worker runs `investigate.exec` outside any checkout), the approval beside
> the command, the watching bar and Settings › Access. Step 4 is
> implemented: a live-system target reads through a ready #398 grant (the
> worker opens its credential into the command's environment; read-only
> queries run without asking in a read-only Postgres session, and every write
> is an `access_write` approval bound to that exact command, which no rule,
> hook or mode covers); the Autopilot control plane is a target answering
> runtimes, recorded checkouts and failed tool calls; and the first use of
> each of the user's logins (`gcloud`, `aws`, `psql`, …) on a computer asks,
> is listed and revocable in Settings › Access, and every write through it
> asks (§6 amendment). Tickets: #589 (step 1), #590 (2), #591 (3), #592 (4), #593 (5), #594 (6). Extends #555 ("Agents
> should request access to things they don't have yet") and builds on the
> shipped access grants from #398 (`packages/contracts/src/access-grants.ts`).
>
> **Trigger:** two workstreams on the canvas capture failure (#573, #583)
> each fixed something real, passed their suites and merged. The user still
> saw the failure. The cause was in the live installation (no checkout
> recorded anywhere, and the caller had no workstream), which neither agent
> could look at. It was found in one database query from outside Autopilot.

## 1. The problem, in general

A user tests their product (any project, not just Autopilot), notices
something wrong, and hands it to an agent. The agent then has only the
repository and the user's words. Everything that shows the cause lives
somewhere else:

- on the computer where the user is testing: the app's logs, its data
  directory, running processes, local services and ports, config outside the
  repository, OS state such as disk, permissions and versions;
- in the running system: a local or remote database, an API's responses, a
  queue, the deployed version;
- in other computers the project uses: runtimes, CI runners, servers.

Without access, agents do what #555 describes: they continue down a path of
workarounds. They reason about an imagined environment, write tests that
build that imagined environment, and report success. The user then falls
back to another tool to diagnose it, which is what this proposal removes.

What the capture case showed, and what applies to any project:

1. **No access to the system under test.** The agent could not see which
   computers were online, what they had, or what the failing call returned.
2. **No reproduction.** Nothing asked the agent to observe the failure before
   fixing it, or to show that the same observation now passes.
3. **"Done" before the user's symptom is gone.** A run ends when its pull
   request is recorded; deploy, update and retry happen unchecked.
4. **Thin report.** The ticket held the user's text, not where it happened
   (which surface, which computer, what was running).
5. **Errors that hand work back to the user.** "Choose the folder in
   settings" was offered while the platform could already do it itself.

## 2. Principle

**An agent may investigate anything the user could, on the computers the
user owns, after the user approves it once, and it changes nothing without
asking.** This is the #398 grant model applied to local and live
diagnostics:

- **Reading is retained.** The user approves an investigation scope once
  (for example "read logs and processes of MyApp on Sam's MacBook Pro").
  Later runs in that project use it without asking again, until it is
  revoked in Settings → Access.
- **Acting is per use.** Restarting a service, writing a file, running a
  migration, or any command not marked read-only is an `access_write`
  approval at that moment. Auto-approve never covers it
  (`accessApprovalCoveredByAutoApprove`).
- **The agent never borrows the user's session.** Commands run under the
  worker on that computer; credentials for a live system come from the
  vault through a #398 grant.

## 3. Proposal

### 3.1 Investigation targets

A **target** is something an agent can investigate, named the same way in
any project:

| Kind | Example | Runs through |
|---|---|---|
| Computer | "Sam's MacBook Pro", "Mac Studio" | the worker on that computer |
| App on a computer | "MyApp (dev build) on MacBook Pro": its log paths, data dir, process name, port | the worker on that computer |
| Live system | a database, an API, a deployment, *the Autopilot control plane itself* | a #398 grant (credential from the vault) |

An agent defines a target the way #398 defines an environment: by finding
out what is there (where the app logs, which port it serves) and proposing
it. The user approves it, and the project then remembers it. A project's
playbook (which already holds `run`, `test` and `capture`) gains
`diagnostics`: the read-only commands that proved useful, recorded by agents
the same way they record a capture command.

### 3.2 `autopilot investigate`

One tool family for engineering runs, design and canvas agents, and the PM:

- `investigate targets`: the project's targets, which computers are online,
  and what each offers (OS, toolchains and worker version; shares #518's
  capability report).
- `investigate request --target … --scope "<what and why>"`: proposes a
  scope; the user approves it once (an `access_identity` approval).
- `investigate run --target … -- <command>`: runs any command on that
  target, checked against the permission rules in §5.2.
- `investigate watch --target … --until stopped`: streams logs, processes
  or traffic while the user reproduces the issue (§5.3).
- `investigate read --target … <path|log|url>`: reads a file, the tail of a
  log or a local URL, within scope.

The worker runs these outside any checkout. It is the same machinery as
`workspace.exec` with a different scope check, so it adds no new transport.
Output is capped, has secrets redacted (the vault's known values and common
token patterns), and is recorded on the run like any tool call.

### 3.3 Reports carry where it happened

A report from the app (bug report, "this is broken" in chat, a flagged
message) already captures view, route, recent client errors and runtimes
(see the #555 report itself). It adds:

- **the computer the user was on**, as a target, so the agent can ask to
  investigate there first;
- **the failing call**, when the report starts from an error: surface, caller
  kind, tool id and full error.

A follow-up report on the same symptom links the earlier attempts' pull
requests and their reproductions.

### 3.4 Reproduce first, prove the same way

- For a bug, discovery records a **Reproduction**: how the failure was
  observed (an `investigate run`, a tool call, a test that fails before the
  change), or why it could not be, which becomes a needs-you item that asks
  for the access it lacks (#555) instead of guessing.
- The hand-off shows the same reproduction passing. A test that mocks the
  condition in question does not count on its own.
- AGENTS.md and the engineering prompt gain the rule from §1.5: before an
  error asks the user to configure something, check that the platform can't
  do it itself.

### 3.5 Done when the user's symptom is gone

- A bug ticket goes to **awaiting confirmation** when its fix merges, not to
  done.
- When the fix is live where the user saw the problem, the platform replays
  the reproduction on the same target. "Live" means the deploy finished, the
  app updated, or the worker on that computer is on the commit. A pass
  closes the ticket. A fail reopens it with the output, so the next attempt
  starts from evidence.
- Workers report their commit (needed here and for stale workers generally).

### 3.6 A second failure starts with investigation

A second report on the same symptom first goes to an investigation run. That
run must use `investigate`, and explains why the earlier fixes didn't hold
before it changes code.

## 4. Order

| Step | Size | Builds on |
|---|---|---|
| 1 Targets: computer and app on a computer; `investigate targets/request/read/run` with retained read and per-use acting | L | #398 grants, `workspace.exec`, #555 |
| 2 Reports carry the computer and failing call; follow-ups link earlier attempts | S | 1 |
| 3 Reproduction in discovery; AGENTS.md rule | S | 1 |
| 4 Live systems as targets (database, API, the control plane) | M | #398 |
| 5 Awaiting confirmation and replay where the user saw it | L | 3, worker version reporting |
| 6 Second failure starts with investigation | S | 2, 3 |

Steps 1–3 cover the common case: the user tests on their own computer,
reports it, and the agent looks there, reproduces it, fixes it and shows it
fixed. They would also have caught the capture failure, since one read of
the control plane showed no recorded checkout.

## 5. Decisions (2026-11-23)

### 5.1 Where an approval applies: the user chooses

Every investigation approval offers its reach, and the user picks:

- **This computer:** the scope covers the target on the computer it was
  asked for.
- **All my computers in this project:** the same scope on every approved
  computer the project uses, including ones added later.

Settings → Access lists each grant with its reach and can narrow or widen it.

### 5.2 Permissions work like Claude Code's

Deciding which commands may run without asking is a solved problem. We copy
Claude Code's permission model rather than inventing one:

- **Rules, not a fixed list.** Each rule is `allow`, `ask` or `deny`, and
  names a tool with an optional pattern: `Run(tail -f ~/Library/Logs/MyApp/*)`,
  `Run(git status)`, `Run(npm run test:*)` (a prefix match), `Read(~/Library/Logs/**)`,
  `Fetch(domain:localhost)`. Deny beats ask, and ask beats allow.
- **Reading is free.** Reading files, listing directories and searching
  inside the approved scope never asks, the way Claude Code's Read, Grep and
  Glob don't. A small built-in set of read-only shell commands (`ls`, `cat`,
  `ps`, `lsof`, `log show`, …) is treated the same way.
- **Everything else asks, with "don't ask again".** The prompt offers
  **Yes**, **Yes, and don't ask again for `<command prefix>`** (which writes
  an allow rule at the reach the user picks in §5.1), and **No, tell the
  agent what to do instead**.
- **Compound commands are checked part by part.** In `a && b | c`, every part
  must be allowed, so an allowed prefix can't hide another command after it.
- **Modes.** One setting per project picks the default: *ask* (the default
  above), *accept reads* (reads and listed commands pass, the rest ask), or
  *bypass* for a sandboxed or throwaway computer. Bypass is never the default
  and is shown on every run that uses it.
- **Levels.** Rules live per user (all projects), per project (shared with
  the project) and per computer (local). They are merged as Claude Code
  merges user, project and local settings.
- **Hooks.** A project can add a check that runs before a command and allows,
  asks or denies it, like a PreToolUse hook.

The #398 rule still holds on top of this: a **write to a live system**
(database, API, deployment through a grant) always asks, and no allow rule
or mode can cover it (`accessApprovalCoveredByAutoApprove`).

### 5.3 The agent does whatever diagnosis needs

Investigation is not limited to reading. Within the permission rules
above, the agent can:

- start, stop and restart the app or a service;
- add temporary logging or a debug build, and run it;
- **watch while the user reproduces it**: tail logs, record a process, and
  capture network traffic or screenshots. The app shows a "the agent is
  watching *target*" bar with **Stop**, and the agent can ask the user,
  "reproduce it now, I'm watching";
- attach a debugger or profiler, or query local databases;
- install a missing diagnostic tool (this asks, as any write does).

The only limits are the permission rules and the always-ask rule for live
writes. Each command and its output is kept on the run, so the user can see
everything the agent did.

## 6. Second case: iam-service P3009 (2026-11-23)

Autopilot's workstream `ws_c4f1a0dcf1` diagnosed the failed migration from the
GitHub log and a local Postgres. It ended with a runbook of manual database
steps. A Claude Code session on the same problem read the Cloud Run job logs
and the real dev and prod databases through the user's own `gcloud`/`bq`
logins. It offered options, and it fixed the problem across 3 repositories.
What this adds:

- **Use my local logins**, always available for anything signed in on
  the user's computer, not one provider. It stands next to an agent
  identity, as an equal option. The first use of each login asks. What
  agents can use is always listed in Settings → Access, with when it was
  last used and what for, and each entry can be revoked at once, even
  during a run (amendment on #589 and #592).
- **Options before committing** when approaches differ in manual work or
  risk, and the user's stated constraints carried into the brief (#597).
- **Work across repositories** (#565) and **asking for missing repositories**
  (#566), moved up next to #589–#591.
