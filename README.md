# Autopilot — M1

A self-hosted control plane for heterogeneous coding agents. The platform owns the
workstream, the git worktree, the branch, the lease and the event log; harnesses
(OpenCode, and later Codex/Claude/Grok) are plugged in as adapters.

This is **M1 — the spine**, built to be tested, not demoed. Everything below runs
locally with no cloud services and no Docker.

---

## Run it

Node 22+ with pnpm and Rust 1.90+ (the worker and the native app are Rust):

```sh
pnpm install
pnpm dev
```

Then run the client in another terminal:

```sh
pnpm native
```

`pnpm dev` starts two processes:

| Process | What it does |
|---|---|
| `api` | The control plane: the Rust server (`autopilot-server`, built by `pnpm dev`) owns the port and the database (embedded PGlite, or `DATABASE_URL`) and runs the TypeScript API behind it for the routes not ported yet. See [docs/server.md](docs/server.md). `AUTOPILOT_API=typescript pnpm dev` runs the TypeScript API alone. |
| `worker` | The Rust worker (`autopilot-worker`, built by `pnpm dev`) — enrolls, leases jobs, runs the harness, streams events |

`pnpm native` builds the native Rust app and attaches it to that API (or starts
the stack itself when nothing is running). The native app is the only client;
the API has no browser UI.

First boot seeds a `Notes API` project with a real git repository and a local runtime.

### Run it on a server

The control plane and a worker also run as containers, for an always-on install
that the native app and other machines connect to. Images, the Swarm/Portainer
stack, authentication and how to connect are in
[docs/deployment.md](docs/deployment.md). Locally nothing changes: without
`AUTOPILOT_API_TOKEN` the API binds to `127.0.0.1` and needs no sign-in, and it
refuses to bind anywhere else without a token.

### The native app

`pnpm native` builds the native Rust app (GPUI) with Cargo and runs it against
the local API. It attaches to a running stack or starts `scripts/dev.mjs`
itself. When the checkout is on an external drive, it first copies the built
app bundle to the app's support directory on the internal disk and launches
that copy, so the drive dropping out does not freeze the running app.
`AUTOPILOT_API_URL` (plus `AUTOPILOT_API_TOKEN`) points it at a remote
control plane instead. Rust 1.90+ is required; the app is macOS-focused today.

The native app is the only client. Engineering, Planning, Design and Projects,
the chat, approvals, diffs, global note capture and bug reports all live there.
The removed workbench's remaining gaps are listed in
[docs/workbench-removal-parity.md](docs/workbench-removal-parity.md).

**Voice mode.** The status bar has a voice control ("Voice off ▾"). Turn it
on there and say "Hey Autopilot", then what you want; the app turns the
command into text on this Mac, sends the text to the voice agent, reads the
reply aloud and opens what the agent points at.

- The first time it is turned on it downloads its models (159 MB, 157 MB
  kept: 51 MB for the wake phrase and the speech detector, 108 MB for
  speech to text) from the sherpa-onnx releases on GitHub into
  `~/Library/Application Support/tech.kadima.autopilot.native/voice/`,
  checks each against a pinned checksum, and shows the progress in the
  status bar. Nothing about you is sent, and nothing is downloaded at launch.
- Audio: the wake phrase and the end of speech are detected on this Mac.
  The default speech-to-text engine, "On this Mac (offline model)", is
  NVIDIA's Parakeet TDT 110M run by sherpa-onnx: a command's audio goes
  nowhere and is never written to disk, and nothing in System Settings has
  to be switched on. Settings → Voice offers four others and says where
  audio goes for each: a larger offline model (Parakeet TDT 0.6B v2, 482 MB
  more, right more often with names and numbers, about half a second slower and
  about a gigabyte of memory), macOS Dictation (Apple's recogniser on this
  Mac, which only works while Dictation is on under System Settings ›
  Keyboard › Dictation), your own Whisper command (also read from
  `AUTOPILOT_TRANSCRIBE_COMMAND`), or a provider's API key (stored, not
  wired up yet). An engine is never switched for you: when macOS Dictation
  is off, the voice popover says so and offers "Use the offline model".
- The 15-second rules: after the wake phrase it stops listening when 15
  seconds pass without speech; after it finishes a reply it listens for 15
  seconds more, so a follow-up needs no wake phrase. Say "Hey Autopilot" to
  interrupt a reply, or "stop" / "cancel" to drop a command.
- macOS asks for the microphone, and for speech recognition only when
  macOS Dictation is the engine. The development bundle is signed ad hoc,
  so it asks again after every rebuild.
- To test the wake phrase: run `pnpm native`, turn voice mode on, wait for
  "Listening for “Hey Autopilot”", say the phrase and watch the control
  change to "Listening…". Try it at desk distance and across the room, and
  say something else first: the very first words after turning it on are
  the least reliable.

Other commands:

```sh
pnpm reset        # wipe .data (database, repos, worktrees) and start fresh
pnpm typecheck    # tsc across all packages
pnpm test         # contracts, API and plugin tests
pnpm worker:test  # the Rust worker, its kit and its harness plugins
pnpm harnesses    # what the worker detects on this machine
pnpm native:test  # native crate tests
pnpm contracts:test   # Rust contracts, replayed against the TypeScript fixtures
pnpm native:build # build the native binary
pnpm native:clippy
```

---

## Updates

The running process records its commit, branch and start time at boot
(`GET /api/version`). Every 60s the UI asks `GET /api/updates`, which fetches
`origin main` and compares the running commit with it. When `origin/main` has
moved, a small icon appears at the bottom right of the status bar; clicking it
lists the new commit subjects, an **Update automatically when idle** toggle and
an **Update & restart** button.

Automatic updates are on by default. The preference is install-wide, not part of
a harness profile: it lives in the database and is readable at
`GET /api/settings`. Change it with the `app.settings.update` command (or
`PUT`/`POST /api/settings`) and `{ "autoUpdate": false }`. The setting is
persisted before any restart is requested, so it survives the restart.

When `autoUpdate` is true, the update poll itself applies an available update if
no run is queued, leased or running. No button press is needed, and an active run
is never interrupted: the panel explains that it is waiting, and a later poll
tries again. Nothing is queued when a run finishes, so a restart only happens on
a poll that still sees an update. With `autoUpdate` false, the status-bar icon and the
explicit button behave as before.

Updating sends the `app.update` command. Both the automatic path and the button
refuse while any run is queued, leased or running, then fast-forward the checkout
with `git pull --ff-only origin main`. `pnpm install --frozen-lockfile` runs only
when `pnpm-lock.yaml` changed, and a `.data/restart.request` file is written.
`scripts/dev.mjs` watches that file and restarts the api and worker children.
Command errors, including an active run, stay in the update panel. The native
app reads the new build on its next launch.

Two instances can share one origin: the main instance tracks `origin/main`,
while a preview instance runs from a separate checkout/worktree on another
branch. Both see the same update notice, and a preview instance that is ahead
of `origin/main` stays quiet rather than offering a downgrade. Give each
instance its own `DATA_DIR` and `PORT`, then point a second `pnpm native` at it
with `AUTOPILOT_API_URL`.

---

## What to try

1. **Create a task.** `⌘N` (or *New task*). Leave the harness on `Scripted` — it does
   real work: writes files, runs `node --test`, commits. Watch the Activity tab stream.
2. **Watch the branch, not just the UI.** While it runs:
   ```sh
   git -C .data/repos/repo_notes.git worktree list
   ```
   Every run gets its own worktree and branch. Nothing is staged in a shared checkout.
3. **Merge it.** A completed run lands in *Review & Merge* with a diff. With no remote,
   *Merge to main* fast-forwards `main` in the bare mirror; with a GitHub/GitLab remote,
   open a pull request first and the action becomes *Merge pull request* and merges the
   real PR/MR. The action follows the forge's reading: *Fix conflicts* starts a run to
   resolve a conflicting PR, *Set ready* publishes a draft, and *Sync merged PR* advances
   the mirror when the PR was already merged externally. Check the local mirror with
   `git -C .data/repos/repo_notes.git log --oneline main`.
4. **Trigger the approval gate.** Create a task with risk *High*. It parks in
   *Needs Action* with no run started. Approve it and the run queues; deny it and the
   workstream is cancelled. The gate is enforced on the command path, not in the UI.
   Retrying the run or sending a follow-up keeps the same gate, and a request cannot
   switch it off for high or critical risk.
5. **Break the worker.** Stop the worker process mid-run. After 30s the lease expires,
   the run turns *stalled*, and a Retry item appears. Restart the worker: its late
   writes are rejected with `stale lease epoch` — the fencing token doing its job.
6. **Attach a screenshot.** Drag an image onto the New task objective (or use the
   attach button), or paste/drop one into the steering composer. The image is stored
   with the workstream, shown in Activity, materialised into the run's worktree, and
   listed in the prompt so the harness can open it. Images on a steering message ride
   along with the follow-up turn. A prompt may also name an image with the
   `@⟦name⟧(attachment:id)` mention that Conductor and other harnesses write; it
   renders as an inline thumbnail (or its filename when the image is unavailable)
   instead of raw marker text.
7. **See what an agent changed.** A run can publish its own screenshots with
   `autopilot image add shot.png --caption "after" --surface "Workstream activity" --viewport "900x1200"`.
   When a run changes a user-visible surface and publishes none, the platform runs the
   project's playbook `capture` command (then its `captureFallback` fixture/render) before
   writing the completion report. A blank or flat capture is refused with its real error.
   Each image appears inline in Activity and the run's screenshots are collected onto the
   completed-task card, so the visual result is reviewable without opening the app the run
   was working on.
8. **Run commands in your own terminal.** The removed workbench had a Terminal tab;
   the native app does not. Find a workstream's checkout with
   `git -C .data/repos/<repo>.git worktree list` and run the commands, checks or
   `claude /login` there.

## Projects and repositories

A **project** is the container above the engineering work. It owns one or more
**repositories**, its planning tasks, and project-level configuration. A repository is
where a workstream checks out and commits; it is no longer the identity of the project.
This matters as soon as one product spans an app, a service and shared infrastructure:
the planning board should be able to hold tasks for all of them without creating three
unrelated project tabs.

The **+** button in the project bar (or *File → New Project…*, `⌘⇧N`) opens the project
dialog. Name the project and, optionally, give it its first repository. A project can be
created before any checkout exists; the gear button in the project bar opens
**project settings**, where repositories can be added, assigned or removed.

A repository is added by its remote URL, or from a **folder on your computer**: drop it on
the field or use *Choose…*. The app reads the folder with git where it is and adds the
repository by its remote, filling in the name and default branch; the control plane is told
where the folder is and never opens it, so this works when the control plane runs on another
machine. A worker on the same computer uses the folder to speed up its first download. A
folder with no remote gets an offer to create a private repository on a connected forge and
push to it. The dialog also lists the folder's untracked local configuration (`.env` files,
keys); what you tick is encrypted and kept in the **project vault**, restored into every
run's checkout and kept out of commits. See [`docs/project-vault.md`](docs/project-vault.md)
and "A checkout on your computer" in [`docs/deployment.md`](docs/deployment.md).

An existing repository can be **assigned** to another project from that manager. This is
the retrospective path for work imported one-project-per-repository: move the checkouts
that belong to one product into the same project instead of cloning them again. The
repository's workstreams move with it; a planning link that only existed in the old
project is cleared, and an imported placeholder project is removed once the move leaves it
empty. A repository that already has workstreams cannot be detached from a project until
that work is archived or moved, because its branches and runs must keep resolving.

When a project has more than one repository, the new-task composer asks which one to work
in. `task.create` therefore accepts an optional `repoId`; omitting it keeps the old
behaviour of using the project's first repository. Workstreams record both `projectId` and
`repoId`, so a single project can have concurrent work in several checkouts without
sharing a worktree or branch.

The project read model exposes the whole collection:

```sh
curl -s localhost:3001/api/projects
curl -s localhost:3001/api/projects/<projectId>
```

Each project carries `stage`, `repositories` (id, name, remote, provider, default branch,
workstream counts), `repositoryCount`, `taskCount` and free-form `configuration`.
The mutations are ordinary commands:

```sh
curl -X POST localhost:3001/api/commands -H 'content-type: application/json' -d '{
  "type": "project.create",
  "payload": {
    "name": "Checkout",
    "description": "Storefront and its API",
    "stage": "planning",
    "repositories": [{ "name": "web", "remoteUrl": "git@github.com:acme/web.git" }]
  }
}'
curl -X POST localhost:3001/api/commands -H 'content-type: application/json' -d '{
  "type": "project.addRepository",
  "payload": { "projectId": "proj_…", "name": "api", "remoteUrl": "git@github.com:acme/api.git" }
}'
curl -X POST localhost:3001/api/commands -H 'content-type: application/json' -d '{
  "type": "project.assignRepository",
  "payload": { "projectId": "proj_…", "repoId": "repo_…" }
}'
```

`project.update` changes the name, description, stage or configuration;
`project.assignRepository` moves an existing repository and its workstreams into the
project; `project.removeRepository` detaches a repository that has no workstreams.

## Projects portfolio

The **Projects** switch in the top bar is the portfolio page: every project, not just
the one selected in the engineering tabs. Projects are grouped by lifecycle stage —
**Concept → Planning → Active → Maintenance → Paused → Archived** — so an idea, a product
in flight and a maintenance-only service stay visibly different kinds of work. The
header summarises repositories, active workstreams and planning tasks; the search box
matches project names, descriptions, organisations and repository names; the stage chips
filter the list.

Clicking a card opens the project detail page inside the same view. Its header carries
the stage, description, repository/task/workstream metrics and the ways into the rest of
the app (*Open planning*, *Open engineering*, *New task*). The tabs are the project's
management surface:

* **Overview** shows the about panel, planning tasks and recent workstreams.
* **Repositories** lists the checkouts and opens the full repository manager, including
  assigning a repository from another project.
* **Harnesses**, **Integrations**, **Rules** and **Skills** are the extension points for
  project-level policy. The Harnesses tab assigns which detected harnesses the project
  may use, picks its default, and can pin an imported account per harness (for example a
  work Claude subscription for one project and a personal one for another); the new-task
  composer and `task.create` both honour that assignment. Forge providers are read from
  the runtime snapshot, and rules and skills will land in these panels without changing
  the page shell.
* **Project settings** edits the name, description, stage and repository collection.

The stage is stored on the project row (`stage`, defaulting to `active` for existing
projects) and is independent of planning-task and workstream status. The desktop
**View** menu exposes the three pages directly: `⌘1` Engineering, `⌘2` Planning,
`⌘3` Projects.

## Planning project manager

Planning opens a project-scoped conversation beside a live context panel. Select
one project from the project tabs (All Work offers the portfolio board). The PM
uses an available, project-allowed native harness and the account assigned in the
project's Harnesses settings. Conversations are stored independently of code
workstreams: a PM message creates no code branch, commit or pull request.

The PM can inspect project tasks, propose task creation or edits, delegate a
focused task to an Engineering workstream, and highlight a specific task, worker,
proposal, or the board in the conversation. A proposal waiting for you is a card
in the conversation with **Apply change** and **Dismiss**; the right-hand panel
lists active work.

Project manager settings support **Review changes**, **Manage board**, and
**Delegate within limits**, plus the worker limit, harness/model choice, and
project-specific planning instructions. These instructions can describe design,
engineering, and research conventions; they are guidance for the PM, not a new
workflow state machine. The composer also carries a harness and model override:
swapping a failing model there does not rewrite the project default, and each
turn records the pair it used. A user drag into **In Progress** is the start
action: under Delegate autonomy it queues one worker
directly, while Review and Board autonomy keep the existing approval gate and
create exactly one pending approval. Tracker sync, API writes and PM board
changes never start work, and existing execution risk gates still apply. The
same drag-and-drop board is available in the context panel; **Open full board**
expands it.

See [Planning implementation and tools](docs/planning.md) for the agent focus
contract, recovery behavior, and API. PM conversations currently require native
harness accounts; OpenShell-only accounts report a configuration error rather
than running outside their required sandbox.

## Planning board

The **Planning** switch in the top bar opens the project-management level above the
engineering view. It is a kanban board of planning tasks: **Backlog → Planned → In
Progress → In Review → Done**. Creating a task records intent only; it does not start an
agent. Drag a card between columns — on the full board or in the project context
panel — drag it up or down to prioritise it, or use the card's arrow buttons to
move between columns or reorder without a pointer. The whole destination column is
persisted; a stale drag from a second window is rejected, visibly rolled back, rather
than corrupting the order. Dropping an eligible engineering or design ticket into
**In Progress** starts it: one workstream (or one design job), or one pending approval
when the project's autonomy asks before starting workers. A second drop reports the
existing worker or approval, and a cancelled, blocked-by-design or ineligible ticket,
or a full project worker limit, is refused with the reason shown on the board.

A planning task owns zero or more workstreams. Clicking a card opens the task as a full
page instead of a modal: the objective, tracker metadata, aggregate result stats and
every linked workstream are shown together, with **Edit task** opening the focused editor
and **Spawn worker** starting a run. **Spawn** (or *Spawn worker* in the task detail) opens
the normal composer with the project, title and objective derived from the task; the
harness, harness config and risk are still chosen per worker, and the objective can be
narrowed to split the task into sub-tasks. The card shows the status of each workstream,
its latest completed summary, diffstat and published screenshots, so the result of a task
is reviewable directly on the board. *Open* still jumps to that workstream in the
engineering view for the full activity and diff.

The board filters by any combination of projects (empty means all) and by text across
task titles, objectives and workstream titles. Filters are client preferences; the
server can also scope the read model with `GET /api/project-tasks?projectIds=a,b`.

The same six columns can be viewed as **Everyone**, **My work** or **Ready to pick up**.
The scope is a client preference and persists with the other filters. My work matches a
ticket's owner against a locally stored identity (tracker id, then email, then name),
because this single-user install has no sign-in. Ready to pick up is unassigned, not
blocked by an unapproved design and not already running; it composes with the project,
text and blocked-by-design filters rather than replacing them. Column counts and the
"hidden by" indicators always describe the active scope. A ticket's owner can be changed
from its detail page with **Assign to me**, **Change owner** or **Unassign**.

Planning tasks carry `external_source`, `external_id`, `external_identifier`,
`external_number` and `external_url`. Those columns are intentionally on the same row as
local tasks, so a tracker sync adopts an existing task instead of creating a parallel one.

## External MCP clients

The project **Agents** tab creates named MCP clients, grants each one a scope per
project, and revokes or rotates a token without disturbing other clients. An
authenticated client discovers six tools: `list_projects`, `read_project`,
`list_tickets`, `read_ticket`, `create_note` and `propose_work`. Each tool states
the scope it requires; reads use the same project/ticket read models as the PM,
notes land in the existing project-note store attributed to the client, and a
work proposal goes through the same delegation and autonomy rules as the PM.
Review and Board leave a proposal for a human; Delegate may start it through the
normal gate. The endpoint is `POST /api/mcp` with a bearer token and has no
anonymous mode.

MCP is a scoped project/ticket surface, not raw database access, a second sync
path or a replacement for the GitHub integration. See
[docs/mcp.md](docs/mcp.md) for the tool table, token model, audit fields,
revocation and the non-goals.

## Tracker integrations

### Linear

Each project can have its own **Linear** connection. Open the project's
*Integrations* tab and fill in the Linear team UUID and API key (or set
`LINEAR_API_KEY` in the environment and leave the key blank). The team id is the
UUID Linear assigns to the team, not its short key such as `ENG`. The optional
*Claim as* user id is the Linear user that Local work is assigned to when it is
claimed; leaving it blank uses the token owner. The connection also has three
switches: import issues, create Linear issues for local cards, and start an agent
on *In Progress*. Import follows Linear's cursor pagination until the team has no
more issues; it is not capped at one page or at 500 issues.

The sync is two-way and preserves the ticket's name (title), description/objective, ticket
key (`ENG-123` and its number), URL, workflow state and assignee. A task's board status is
mapped by Linear state **type** first (`completed → Done`, `started → In Progress`,
`unstarted → Planned`, `backlog → Backlog`), with optional explicit state overrides in
the integration config. An issue that is in review or QA maps to *In Review*.

The planner is the authority for starting work:

* Moving a card to **In Progress** in Autopilot claims the Linear ticket (assigns it to the
  configured user) and immediately queues an agent for it. Nothing starts if there is
  already an active workstream for the card.
* A status change that arrives **from Linear** updates the card, its state and assignee,
  but never starts an agent. The sync engine only writes board rows; it does not call the
  task-creation command path.
* Local edits made since the last pass win over a remote change by default (configurable
  with `conflictPolicy: "remote"`). A local change that has not been pushed is marked with
  `↻ sync` on the card.

### GitHub Issues

A project can also connect one GitHub repository on the same *Integrations* tab.
Click **Connect with GitHub** to authorize through GitHub's OAuth device flow,
then search and select the repository from the account's list — no `owner/name`
string and no personal access token is pasted into the UI. The server needs only
a public `GITHUB_OAUTH_CLIENT_ID` from an OAuth App with Device Flow enabled, and
no client secret is stored. Put the value in the checkout's `.env`; the API
loads that file itself, so `pnpm dev`, `pnpm dev:api` and desktop launches all
see it. The polling cap, scopes, excluded labels and branch/PR pairing rules are
documented in [docs/github-issues.md](docs/github-issues.md). The authorized
GitHub account belongs to the install, not to one project: after connecting
once, every other project opens straight to the repository picker. Existing
token-based connections keep working. Pull requests returned by the issues API
are skipped, as are issues carrying an excluded label. An expired or revoked
OAuth credential is renewed automatically when GitHub supplied a refresh token;
otherwise the connection becomes **needs reauthorization** and the Integrations
tab, planning board and task page all offer the same in-place **Reconnect
GitHub** action.

GitHub Issues is two-way like Linear, but GitHub only has open/closed state:
`Done` closes as completed, `Cancelled` closes as not planned, and every other
column maps to open. Moving a card to *In Progress* claims the issue by assigning
it first. A GitHub-backed task gets an issue-numbered branch
(`agent/gh-42-…`) and its pull request body gets `Closes #42` (or
`Closes owner/repo#42` across repositories), so merging closes the issue.

Both trackers are polled in the background (default every 60s; set
`AUTOPILOT_TRACKER_SYNC_MS`, the legacy `AUTOPILOT_LINEAR_SYNC_MS`, or `0` to disable)
and can be run on demand with **Sync now**. The commands are
`project.integration.save`, `project.integration.delete` and
`project.integration.sync`; `projectTask.assign` assigns a card directly. Credentials are
stored on the project integration row and never returned to the client.

### Ticket delivery state

A ticket travels with the work instead of being updated from memory:

- Starting a worker moves the card to **In Progress**.
- Opening a change request moves it to **In Review**. The PR title carries the
  ticket reference and the body uses the provider's native closing phrase:
  `Closes #42` on GitHub, `Fixes ENG-123` on Linear. When another workstream on
  the same ticket is still open, the PR is partial and uses `Part of #42` or
  `Refs ENG-123` instead of closing it.
- Only a provider-confirmed merge (or an explicit integrate on a local-only
  repository) moves the card to **Done**. A completed run or a finished
  workstream by itself never marks a ticket done.

Continuing workstreams keep their `project_task_id`, so a follow-up branch still
answers to the same card and issue. When a project has no tracker, the tracker is
disabled, or its connection is unusable, the Autopilot board is the source of
truth; the board card, task detail and Integrations tab show the active delivery
source rather than implying that a broken connection owns the card.

## Importing Conductor workspaces

*File → Import Projects…* (or `⌘I`) reads the local Conductor catalog
(`~/Library/Application Support/com.conductor.app/conductor.db`, overridable with
`CONDUCTOR_DB_PATH`) and offers its repositories as projects. Conductor calls its
worktrees "workspaces"; the import creates one project per repository, carrying the
open and total workspace counts so "actively working on" is useful immediately. The
project is still a container: once imported, the project overview can assign repositories
from other imported projects or add a new checkout. Each
open/unarchived Conductor workspace is also imported as an Autopilot workstream,
so opening the project shows the work that already exists in Conductor instead of
an empty list. An imported workspace records a `workstream.imported` entry in its
activity and translates Conductor's stage into Autopilot's: **Backlog** when
nothing has been created in the branch yet, **Running** when it has work,
**Ready for review** for `in-review`, **Merged/Done** for `done`, and
**Cancelled** for `canceled`.
Its Conductor chat transcript is replayed into the timeline as user and assistant
messages, and the active session's harness and model are carried over so the
first follow-up continues with the same tools rather than a cold default. Images
the user pasted into Conductor are read from the workspace's attachment files and
imported with the message, replacing Conductor's `@⟦name⟧(attachment:id)` marker
with the actual image (or leaving the filename when the file has been deleted).
The branch's committed and working-tree change summary is read from Conductor's
checkout, so the list shows what actually changed; the Changes tab reads the
branch through the imported repository link even before an Autopilot run. The
first run on the branch takes over the state as usual. Archived Conductor
workspaces stay out of the list, and the sync is idempotent across restarts.

Projects imported by an older build are repaired by the boot sync: the next
launch refreshes their workspace counts, fixes their placeholder state and adds
the missing import history and chat transcript. The **Re-sync** button in the
import dialog runs the same repair on demand, for projects registered before this
behaviour existed.

Import is registration, not a clone. The project remembers Conductor's checkout, so the
first task seeds its bare mirror from the local repository and points `origin` at the real
remote — no network download for every project at import time. The dialog lists already
imported projects and repositories whose checkout is gone (those fall back to the remote).

The project bar also carries the view controls:

* The **filter icon** opens a popover with a name search, an *actively working on* toggle,
  and multi-select organization chips. Selecting more than one organization shows their
  tabs together. Organizations come from the remote owner (`github.com/kadima-tech/…` →
  `kadima-tech`); repositories without a remote sit under **Local**.
* Drag a tab to reorder it, or focus it and use **Alt+←/→**. The order is stored on the
  server (`project.reorder`) and survives reloads. Filtering does not scramble hidden tabs.

---

## Archiving work

Finished or abandoned workstreams can be archived instead of deleted. Archiving
removes the workstream and its branch from every normal list (sidebar groups,
the sidebar, ⌘K) while keeping the event log, runs, git worktree and branch
intact. Use the archive button on a list row or in the detail header; the archived
item moves to the **Archived** section in the sidebar, where it can be selected or
restored.

```sh
curl -X POST localhost:3001/api/workstreams/<id>/archive
curl -X POST localhost:3001/api/workstreams/<id>/unarchive
curl -s 'localhost:3001/api/workstreams?archived=1'
```

The equivalent commands are `workstream.archive` and `workstream.unarchive`, and
`workstream.archived` / `workstream.unarchived` events keep the flag derivable from
the log on replay.

---

## Archiving work

Finished or abandoned workstreams can be archived instead of deleted. Archiving
removes the workstream and its branch from every normal list (sidebar groups,
the sidebar, ⌘K) while keeping the event log, runs, git worktree and branch
intact. Use the archive button on a list row or in the detail header; the archived
item moves to the **Archived** section in the sidebar, where it can be selected or
restored.

```sh
curl -X POST localhost:3001/api/workstreams/<id>/archive
curl -X POST localhost:3001/api/workstreams/<id>/unarchive
curl -s 'localhost:3001/api/workstreams?archived=1'
```

The equivalent commands are `workstream.archive` and `workstream.unarchive`, and
`workstream.archived` / `workstream.unarchived` events keep the flag derivable from
the log on replay.

---

## Archiving work

Finished or abandoned workstreams can be archived instead of deleted. Archiving
removes the workstream and its branch from every normal list (sidebar groups,
the sidebar, ⌘K) while keeping the event log, runs, git worktree and branch
intact. Use the archive button on a list row or in the detail header; the archived
item moves to the **Archived** section in the sidebar, where it can be selected or
restored.

```sh
curl -X POST localhost:3001/api/workstreams/<id>/archive
curl -X POST localhost:3001/api/workstreams/<id>/unarchive
curl -s 'localhost:3001/api/workstreams?archived=1'
```

The equivalent commands are `workstream.archive` and `workstream.unarchive`, and
`workstream.archived` / `workstream.unarchived` events keep the flag derivable from
the log on replay.

---

## Architecture

```
apps/server/              the Rust control plane: port, database, ported routes, forwarding (docs/server.md)
apps/api/src/db/          schema + PGlite/pg driver
apps/api/src/domain/
  store.ts                the single write path: append events → project → broadcast
  projector.ts            pure fold over the event log (status + attention + stats)
  commands.ts             task.create, approval.resolve, retry, cancel, provider-aware integrate
  attachments.ts          image validation/storage for tasks and steering messages
  run-images.ts           collects the screenshots a run published for the completed task
  integration.ts          pure merge decision (local-ff / merge-pr / sync-then-merge / refuse)
  repo-manager.ts         bare mirrors, per-run worktrees, explicit fetch + fast-forward integration
  worker-hub.ts           enrollment, leases, fencing, heartbeats, reconciliation
  views.ts                read models
apps/native/              native GPUI client (Engineering, Planning, Design, Projects)
packages/contracts/       zod schemas + the portable PR skill shared by api and worker
crates/contracts/         the same contracts in Rust, for the worker and the native app
crates/platform/          OS secure store and machine id, shared by the native app and the worker
apps/worker/              the Rust worker: control loop, leases, detection, identity, vault
apps/worker/kit/          what a harness's worker half is written against (process, git, tools, probes, OpenShell)
apps/worker/plugins/      each harness plugin's worker half, compiled into the worker
skills/pull-request/      the checked-in agent contract for branches and PRs
```

Five rules hold the thing together:

1. **One write path.** Commands append events; state is a projection. Nothing writes
   `workstreams.status` directly.
2. **Deterministic projection.** `project(events)` is pure. Boot replays every
   workstream from the log, so a restart reconciles instead of trusting stale rows.
3. **Leases with fencing tokens.** Every write from a worker carries `(leaseId, epoch)`.
   A resurrected worker with a stale epoch is rejected — heartbeats alone cannot do this.
4. **Idempotency.** Commands take an idempotency key; the response is replayed on retry.
5. **Server-owned state.** The native client renders snapshots and deltas; sidebar grouping
   and attention are computed server-side, so reconnect cannot produce a divergent view.

### Worktrees and branches

This is the part the design is built around.

```
.data/repos/<repoId>.git                  bare mirror — the only shared object store
.data/worktrees/<wsId>/home               the workstream branch  (agent/<slug>-<id>)
```

* A workstream has **one worktree**, and every run in it works there, on the workstream
  branch. Different workstreams still get different worktrees, so agents working on the
  same repository never share a checkout — no stashing, no checkout races, no dirty-tree
  bleed. Runs on one workstream are serialised, so there is nothing to isolate by
  directory.
* Turns of one workstream intentionally share a path: harness sessions are keyed by
  working directory, so a per-run worktree made continuation impossible — DSH refuses to
  resume "a session recorded in <another path>".
* Each turn starts from the branch tip (`reset --hard` plus a clean of untracked files),
  so a failed attempt cannot leak into the next one.
* The platform — not the harness — decides the branch and makes the commit. Harnesses
  that manage worktrees internally still operate in the directory we hand them, so the
  PR stays a single clean branch.
* On completion the run branch is fast-forwarded into the workstream branch. With no
  review provider, *Merge to main* fast-forwards the mirror's base branch with a
  compare-and-swap ref update. If the mirror's base moved underneath it, the merge
  fails loudly instead of rewriting history.
* With a GitHub or GitLab remote, *Merge pull request* pushes the current workstream
  branch first, asks the provider for live mergeability, merges the PR/MR through the
  provider, fetches the real base branch, and only then advances the local mirror. A
  conflicting or blocked PR is never reported as merged.
* A new workstream is created from the latest base — `origin/<base>` after an
  explicit fetch when a remote exists, the mirror's own branch otherwise — never
  from a stale local branch. If that fetch fails, task creation is refused rather
  than starting on history the reviewer cannot see.
* The rules that go with this topology are delivered to every LLM adapter in its
  prompt and checked in as [`skills/pull-request/SKILL.md`](skills/pull-request/SKILL.md):
  start from the freshest base, give subagents their own worktrees, verify the
  change, and treat the PR as done only when it is pushed, open and conflict-free.
* Worktrees are registered in the `worktrees` table, so a run's workspace is always
  attributable.

Git refuses to check the same branch out twice, so "many agents on one branch" is
implemented as *many run branches forked from one workstream branch*. That is the only
model that stays correct under concurrency; anything else serialises or corrupts.

### Pull request contract

Every LLM adapter receives the same contract, so "what does done mean?" no longer
depends on which harness happened to run. It is defined once in
`packages/contracts/src/pr-skill.ts`, composed into the prompt by
`buildPrompt()`, and mirrored at
[`skills/pull-request/SKILL.md`](skills/pull-request/SKILL.md) for tools that
discover repository instructions. A `node:test` suite fails if the two drift.

The agent owns the change, the evidence and the PR text. The platform owns git:
it commits the worktree, pushes the branch and opens the pull request. An agent
that runs `git commit`, `git push` or `gh pr create` is violating the contract,
not helping. If the run provides the `autopilot pr open` hand-off, it is used
once as the final action; otherwise the agent ends with the same title and body.

Work is done only when all of these hold:

- [ ] the change is complete, scoped and inside the worktree;
- [ ] the platform has committed it and pushed the branch to the remote;
- [ ] the PR/MR is open against the correct base branch;
- [ ] the PR has no merge conflicts with the latest base;
- [ ] required checks are green, or every failure is explained as pre-existing;
- [ ] the description says what changed, why, how it was verified and what risk
      remains;
- [ ] the diff contains no secrets and no unrelated files.

`workstream.openChange` enforces the conflict part before it pushes: it fetches
the base and runs a `git merge-tree` check (git 2.38+), refusing to open a PR
from a branch that would conflict. Merging is always a human decision; agents
may not merge or weaken a check to make a PR look green.

See [docs/architecture/02-pr-skill.md](docs/architecture/02-pr-skill.md) for the
sources and the full delivery path.

### Harness detection

The platform does not assume which agent CLIs exist. Each runtime probes its own
machine and reports what is installed, what version, and whether it can actually start.
Routing is chosen from that report.

```
pnpm harnesses            # table of every harness in the catalogue
pnpm harnesses --json     # machine-readable
pnpm harnesses --debug    # every PATH candidate that was probed
```

Detection semantics worth knowing:

* **Bundled CLIs count.** A GUI app can ship its CLI inside the bundle and only link it
  onto PATH during an "install command line tool" step — so the catalogue also probes known
  bundle locations (`extraPaths`), which is how DeepSeek Harness is found here.
* **Every PATH candidate is probed, not just the first.** A stale npm shim can shadow a
  working Homebrew install; the first match is then the broken one. The runtime prefers
  whichever installation answers `--version` successfully and reports the ones it passed
  over (`others`).
* **`broken` is a real state.** Installed but unable to start (missing platform payload,
  wrong arch, failing version flag) is reported as broken with the underlying error, and
  is never routed to. A requested-but-broken adapter fails at `task.create` with the
  reason instead of queueing a run that can only fail later.
* **Detection is live.** Probes run on registration and every 45s; a harness installed
  while the runtime is up appears without a restart, and one removed disappears.
* Adapters are separate from detection: a harness can be `ready` with no adapter yet
  (Claude Code and Codex currently are), and is then shown but not offered for routing.

To check what the running system sees:

```bash
curl -s localhost:3001/api/harnesses | jq '.harnesses[] | select(.installed)'
```

The sidebar shows the same data, including a broken install (amber) with the reason on
hover.

### Harness configuration

Most agent CLIs already support several identities as separate config directories
(`CLAUDE_CONFIG_DIR` for Claude Code, `XDG_CONFIG_HOME` for OpenCode, `CODEX_HOME` for
Codex). Autopilot builds on that rather than inventing a settings schema:

* **Detected, then imported.** Any `~/.claude*` variant, `~/.config/opencode`, `~/.codex`,
  `~/.grok` is offered as a one-click import in the harness panel (click a harness in the
  sidebar). A manual path is accepted too.
* **Allowlist, not dump.** A profile captures configuration only — `settings.json`,
  `CLAUDE.md`, `agents/`, `skills/`, … Session transcripts, telemetry, shell snapshots and
  anything matching credential patterns are never copied. Pointing an import at a secrets
  file is refused outright.
* **Snapshot, not reference.** Files are copied at import time, so editing a live config
  does not silently change a run under way. Re-importing the same name refreshes it.
* **Per-run delivery.** The snapshot travels with the lease; the worker writes it inside
  the run's git dir and points the harness at it. Two runs can use two configs
  concurrently, and the harness only sees the one the task selected.
* **Profiles are harness-bound.** Selecting a Claude profile for an OpenCode run is
  rejected at `task.create` rather than failing inside the harness.

### Approvals belong to Autopilot

A harness has no human attached to a headless run, so its own approval prompt can
only stall the run (or be silenced with a blanket "allow everything" flag). Autopilot
therefore owns the decision: high and critical risk tasks, their retries and their
follow-up runs park in **Needs Action** until the approval record is resolved.

The harness side is non-interactive by construction. OpenCode's non-interactive
`run` has no approval prompt, Codex and DeepSeek Harness are always started with
`approval_policy=never`, Antigravity with `--dangerously-skip-permissions` and Grok
with `--always-approve`; those are no longer per-profile toggles that can leave a run
waiting for an answer. Claude keeps a tool policy (`acceptEdits`,
`bypassPermissions`, `dontAsk`, `plan`), but the presets that stop for an approval
prompt are not offered. Resolving an approval is the only thing that moves a
`pending_approval` run into the queue, and it uses the adapter the task actually
routed to.

Inside a run, Claude's `acceptEdits` would deny every shell command outside its
own allowlist, including tests and typecheck. Workstream runs therefore get a
`PreToolUse` hook (`autopilot approval hook`, passed with `--settings`) that asks
the control plane (`POST /api/agent/tools/approval`) before `Bash`, `WebFetch`,
`WebSearch` and MCP calls. Calls covered by an approval rule run at once: the
built-in rules (`DEFAULT_TOOL_APPROVAL_RULES` in
`packages/contracts/src/tool-approval.ts`) cover tests, typecheck, lint, build and
read-only commands, and every segment of a compound command must be covered.
Anything else becomes a `tool` approval in **Needs Action**; the hook waits up to
25 minutes for Approve, Deny or **Always allow**, which stores the rule for the
project in `tool_approval_rules`. Command substitution and file redirects always
ask. An approval left open when its run ends is dropped. With OpenShell enabled
Claude runs with `bypassPermissions`, so no hook is installed.

### Sandboxed runs with NVIDIA OpenShell

Harness-level sandboxes are the usual reason an agent cannot use `bash`: Codex's
`workspace-write` and DSH's permission modes depend on kernel facilities that are
often unavailable or blocked. [NVIDIA OpenShell](https://github.com/NVIDIA/OpenShell)
moves that boundary outside the agent: the harness runs in a Landlock/seccomp
sandbox with an unprivileged identity and a default-deny network, and the
harness's own sandbox can be permissive.

Detection is independent of harness detection — a machine can have every harness
ready and no usable gateway. A runtime reports OpenShell as `missing`, `broken`,
or `ready`; a profile that requests it is rejected at `task.create` if no online
runtime is `ready`.

Enable it per harness profile (**Run inside OpenShell**, **OpenShell image**,
optional **OpenShell policy file** / **Extra allowed hosts**) or fleet-wide with
`AUTOPILOT_OPENSHELL=1`. The image is an OCI image containing the harness and its
tools, because the sandbox does not run the host's binaries. Autopilot generates
a policy with an explicit model/source/registry allowlist, uploads the worktree,
execs the harness, downloads the working tree, and leaves `.git` alone so the
platform still owns the commit.

When the harness panel shows OpenShell as `missing` or `broken`, **Install
OpenShell** runs NVIDIA's official installer on the runtime that reported the
harness and starts its local gateway. The installer's environment is filtered so
the runtime's model keys are not handed to a downloaded script, and installation
never happens automatically. Unsupported hosts are rejected before download.

See [docs/openshell.md](docs/openshell.md) for the run pipeline, setup,
environment variables, security notes and limitations.

### Harness accounts and allowances

A run uses a **configured account**: one added in Settings → Accounts with a
credential stored through its harness (a token or API key in the vault, or a
connected subscription). Only configured accounts are offered in pickers and on a
project's Harnesses tab, and only a harness that has one is routed to, because a
configured account is the only kind every approved computer can use.

What a computer merely has (its own sign-in, a config folder such as
`~/.claude-work`, a folder imported without a credential) is a **candidate**. It
is listed under "Found on your computers" in Settings → Accounts with a Set up
button, and nothing runs on it until it is added as an account. Each account is
its own row, so two Claude accounts appear separately with their own plan and
usage.

A configured account's usage is read with its own credential. When an approved
runtime receives the vault, it decrypts each account's token or key in memory and
asks the harness's `credentialUsage` hook for the allowance. A connected
subscription asks the control plane for a short-lived broker token over the
runtime's socket (`broker.token`); a token it already has cached is reused, and
reads are not audited unless they refresh it. The runtime sends only the allowance back
(`credentials.usage`), never the credential. A Claude `setup-token` token that
the usage endpoint refuses is read from the `anthropic-ratelimit-unified-*`
headers of a one-token request instead. A harness or key kind with no usage
source says so (an API key is "billed as API credits").

A candidate's usage comes from the harness's own local sign-in. Each row reads the credentials belonging to its own
config directory: `<dir>/.credentials.json` on Linux/Windows, and on macOS the
per-directory keychain item Claude Code stores (`Claude Code-credentials` for
`~/.claude`, `Claude Code-credentials-<sha256(dir)[:8]>` otherwise). Runs using an
imported profile link that same directory's credentials into the run, so selecting
a work profile cannot silently use the personal login.

A project can assign one account per harness by selecting it on the project's
**Harnesses** tab. Tasks that route to that harness start on the assigned account,
even when the caller did not send a `profileId`; with none assigned they start on
the harness's first account. A run always has an account: `task.create` rejects a
task when the harness has none, or when the assigned account has been deleted,
belongs to another harness or has no working credential, instead of falling back
to a computer's own sign-in. An explicit per-task account still wins, and retries
keep the account the task was created with. Only the `scripted` test double runs
without one.

| Harness | Subscription | Allowance |
|---|---|---|
| Claude Code | `subscriptionType` from OAuth credentials | 5-hour + weekly windows, plus optional extra-usage credits |
| Codex CLI | `plan_type` from the ChatGPT usage endpoint (a connected ChatGPT account via a broker token) | 5-hour + weekly windows, plus credit balance / unlimited |
| DeepSeek Harness (API key) | `api` | total pay-as-you-go balance from the account's key or `DEEPSEEK_API_KEY` |
| Other detected harnesses | — | reported as "not available" rather than guessed |

Probes are read-only and cached for five minutes. Tokens never leave the runtime:
only the normalized allowance numbers (and the account label the harness already
stores) are sent to the control plane. A refresh that fails keeps the last known
meters and marks them `stale` instead of blanking the display. On macOS, Claude's
OAuth token is read from the login keychain item matching that config directory;
set `AUTOPILOT_USAGE_KEYCHAIN=0` to use only `.credentials.json`. The sidebar
renders the compact meters; clicking a row opens the full breakdown with reset
times and provenance.

### Adapters

One adapter per harness; all of them share the same contract (platform owns the
branch and the commit, harness runs non-interactively in the worktree).

| Harness | Adapter | Non-interactive interface | Verified |
|---|---|---|---|
| OpenCode | `opencode` | `opencode run --format json` | end-to-end |
| Codex CLI | `codex` | `codex exec --json` | end-to-end |
| Claude Code | `claude` | `claude -p --output-format stream-json` | blocked: needs `claude /login` |
| Antigravity | `antigravity` | `agy -p` | blocked: needs a writable `~/.gemini/antigravity-cli` |
| Grok Build | `grok` | `grok -p --output-format streaming-json` | blocked: needs `grok login` |
| DeepSeek Harness | `dsh` | `dsh headless --json` | blocked: needs a writable `~/.dsh` + API key |

Three rules the adapters follow:

* **The rules travel with the prompt.** Every adapter sends the same Autopilot run
  rules before the task: the worktree is the only writable place, git belongs to
  the platform, and the run is unattended. Claude receives them through
  `--append-system-prompt`; the CLIs that accept a single prompt get them at the
  head of that prompt. Agents no longer spend their first turns rediscovering
  what they may do.
* **Spawn the binary detection verified, not the name.** PATH can hold a broken
  install ahead of a working one (`~/.n/bin/codex` shadowing
  `/opt/homebrew/bin/codex`); detection probes all of them and reports the one
  that answers, so adapters spawn that absolute path.
* **Isolate state, link credentials.** A per-run home keeps concurrent runs from
  sharing one session database, and makes runs work on read-only homes. Auth
  files are symlinked from the real home into it, so a settings-only profile
  does not silently lose the login.

Per-harness settings (permission modes, sandbox policy, reasoning effort, …) are
declared in the harness catalogue and rendered generically; see
`HarnessSettingField`.

### Sessions and continuation

Each turn is a new harness process, so continuity has to be arranged rather than
assumed.

* **Sessions are resumed by default.** The runtime records the harness-native session id
  (`session.started`, persisted in the `sessions` table) and hands the latest one for the
  same workstream *and the same adapter* to the next run. Claude resumes with `--resume`,
  Codex with `exec resume`, OpenCode with `--session`, DSH with `--session-id`, and all
  six harnesses expose a flag for it. The run reports whether it resumed.
* **Only same-workstream, same-adapter sessions are reused.** A session from another
  branch or another harness would have the agent reasoning about work that is not this
  work — worse than a cold start.
* **When a session cannot be resumed**, the UI offers *Continue in new workstream*: it
  closes the current workstream and opens a new one whose objective is a transcript —
  original objective, recent conversation, what each run reported, and the commits made.
  The hand-off is visible on purpose; silently dropping context is the failure this
  avoids.
* Grok and Antigravity have no resume support wired yet; they start fresh each turn.

### Repository providers

Where a change goes is a provider, not a GitHub-shaped assumption:

```
GET /api/providers     # github · gitlab · local, with who is authenticated
```

* **GitHub** — `GITHUB_TOKEN` / `GH_TOKEN`, or the `gh` CLI's stored credentials.
  This is the forge credential for pushing and opening pull requests; the
  project issue-tracker connection above uses the install's GitHub OAuth account.
* **GitLab** — `GITLAB_TOKEN`, or `glab`.
* **Local mirror** — no remote; integrates by fast-forward. Modelled as a provider so
  "unconfigured" always has a defined behaviour.

`project.create` registers a repo by URL and clones its mirror immediately, so a bad
remote fails at creation. `workstream.openChange` pushes the workstream branch **from the
bare mirror** (never a worktree, so what is reviewed is exactly what was committed) and
opens the PR/MR. The review link is derived from the event log, so a rebuild cannot lose
it.

Integration is provider-aware. A bare mirror has no `origin/*` refs, so the base branch
is fetched with an explicit refspec (`+refs/heads/main:refs/remotes/origin/main`) before
any comparison. If a change request exists, the workstream branch is pushed to its head
first, then `getChangeRequest` reads live `mergeable` / `mergeable_state` (GitHub) or
`merge_status` / `detailed_merge_status` (GitLab). Only a mergeable change request is
merged, via `PUT .../merge`; the mirror is updated to the fetched merged sha, and the
workstream is marked integrated only when the target branch actually advanced. A remote
repository with no change request is refused with "open a pull request first"; the local
provider keeps the fast-forward path. The decision itself lives in the pure
`domain/integration.ts`, with `node:test` coverage for conflict and behind-remote cases.

The same provider readings are polled in the background (`domain/change-sync.ts`), cached
on the workstream and broadcast to every client. A PR that becomes conflicting or blocked
therefore stops advertising itself as ready to merge before the user clicks. If the
provider reports the PR already merged (for example from the GitHub UI), the mirror is
fast-forwarded to the merged base and the workstream finishes instead of staying on
"Ready to merge" forever.

Credentials are detected, never assumed: a missing token is reported in the UI as
"no credentials — set GITLAB_TOKEN…" rather than failing at push time.

### Automatic pull requests

A completed run on a GitHub/GitLab-backed repository now opens its own change
request. The agent supplies the title and description through a small tool, and
the platform does the commit and the push:

```sh
autopilot pr open --title "Add note filtering" --body "Adds a filter parameter to the list endpoint."
```

Every harness adapter puts that executable on the agent's `PATH` for the duration
of the run (the scripted adapter calls the same endpoint directly). It talks to a
run-scoped endpoint (`POST /api/agent/tools/open-change`)
with a token minted for the lease, so the capability cannot leak to another run
or outlive the lease. The request is recorded as a `change.requested` event; the
PR is opened after the runtime exits and the platform has committed the
worktree, so it always points at the committed branch rather than a partial
change.

If the agent never calls the tool, the platform still opens the PR from the
workstream title, objective and run summary — the tool exists to improve the
copy, not to opt in. A follow-up run on a workstream that already has a PR pushes
the updated branch to it instead of opening a second one. Provider failures are
recorded as `change.failed` and never turn a completed run into a failed one.

---

## Current limits

Honest list, so nothing here is mistaken for finished work.

* **The scripted adapter is the default.** It is deterministic and does real git and
  test work, but it is not an LLM. The OpenCode adapter is implemented against
  `opencode run --format json` (CLI 1.18.x) and is selectable in the New Task dialog —
  it runs end-to-end (a real run creates files, and the platform commits them). Each run
  gets its own harness data home inside the run's git dir, so concurrent runs do not
  share one session database.
* **One shared operator token, no identities.** Loopback installs need no sign-in;
  a network-reachable API requires `AUTOPILOT_API_TOKEN`, and runtimes enroll with
  one shared worker secret (no per-runtime revocation yet). The approval *gate* is
  real and enforced in the command path; identity is not. See
  [docs/deployment.md](docs/deployment.md).
* **Workers must share the control plane's disk.** Leases hand over worktree paths,
  so only a runtime that can read the API's `DATA_DIR` receives work. A worker on
  another machine can enroll and report its harnesses but is not given leases.
* **Jev decides two things only.** It picks a model when a task has none (with the project's own key, Settings → project → Automatic model routing, else the install-wide key) and picks the action for a spoken command that needs no reasoning (the install-wide key; `docs/voice.md`). The install-wide key is set in Settings → Harness defaults → Jev routing key. `routing.decided` is otherwise emitted with a deterministic policy, and every Jev failure falls back visibly.
  The record shape is in place; the classifier is not.
* **Change-request state is polled.** Mergeability, review blockers and external
  merges are read from the provider every 30s while a workstream has a linked
  change request (override with `AUTOPILOT_CHANGE_SYNC_MS`; `0` disables the
  poll). The answer is cached on the workstream and broadcast over SSE, so the
  list, sidebar and detail pane cannot disagree about whether a PR can merge.
  Webhooks are still not implemented.
* **Trackers are polled, not webhooked.** Project-scoped two-way sync exists for
  Linear and GitHub Issues (ticket keys, descriptions, states, assignees and
  claim/close). GitHub Issues syncs one repository per connection, skips pull
  requests and excluded labels, and caps one pass at 1,000 issues by default.
  Board movement is explicit: moving to *In Progress* claims the ticket and starts
  one agent, and external moves never start work.
* **No previews or mobile.** Deliberately deferred — see
  [docs/architecture/00-core-components.md](docs/architecture/00-core-components.md).
  MCP ships as the narrow project/ticket surface described above; it does not
  expose the full REST API, a model gateway or tracker sync.
* **Concurrency is per-computer capacity, not a queue.** Each computer runs a set
  number of agents at once, counting runs, PM turns and design stages together across
  every harness and account. The limit is what you set for it in Settings → Computers
  ("Agents at once"), else what its worker asks for (`AUTOPILOT_MAX_CONCURRENT_RUNS`),
  else 4. There is no limit per account or per harness, so adding a computer adds
  capacity. The dispatcher fills every free slot. Runs on the *same* workstream still
  serialise — they share one branch, so parallel runs would race the fast-forward back
  into it. A queued turn says why it is waiting when the reason is not capacity, such as
  no computer being able to open its account's credential.

* **OpenShell is opt-in and image-based.** The sandbox runs an OCI image you build, not
  the host's harness install; the generated network allowlist is a starting point and
  private model endpoints need a custom policy. See [docs/openshell.md](docs/openshell.md).
The native app uses the same defaults; override `AUTOPILOT_API_URL` to attach to
another instance.

**No native notifications.** Check macOS System Settings → Notifications → Autopilot.
The dock/tray badge and the in-app attention chip work without notification permission.

**An agent says Bash is unavailable.** That is usually the harness's own sandbox
failing to start, not Autopilot. Enable **Run inside OpenShell** on the profile (the
harness can then run with its internal sandbox off, because OpenShell enforces the
boundary), or install OpenShell from the harness panel first.

**OpenShell reports `broken`.** `openshell status` is the source of truth; the harness
settings panel shows its detail, and `pnpm harnesses` prints it. Common causes are no
gateway running, Docker older than 28, or an Intel Mac (OpenShell supports Apple Silicon
and Linux). **Install OpenShell** in that panel runs the official installer again; a
sandbox run also needs an image that contains the harness — see
[docs/openshell.md](docs/openshell.md).
