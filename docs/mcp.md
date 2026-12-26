# External MCP clients

Autopilot exposes a small, project-scoped MCP endpoint so an external agent can
read the same project and ticket state as the PM, file a project note, and ask
Autopilot to start eligible work. It is not a database endpoint, a second sync
path, or a replacement for the GitHub integration.

## Transport and authentication

- Endpoint: `POST /api/mcp`
- Transport: JSON-RPC 2.0 over HTTP (stateless Streamable HTTP-shaped subset).
  `initialize`, `ping`, `notifications/initialized`, `tools/list` and
  `tools/call` are supported.
- Authentication: `Authorization: Bearer <client token>`. Every request,
  including `initialize` and `tools/list`, requires a live token. There is no
  anonymous access.
- Protocol versions: `2025-03-26` and `2024-11-05`.
- `GET /api/mcp` returns a non-secret description of the endpoint and its
  scopes.

The token is minted once per client and shown once. Only a SHA-256 hash and a
short display prefix are stored in `mcp_clients`. Rotating a token invalidates
the previous one immediately; revoking a client invalidates every request from
it.

## Tools and permissions

Each tool declares the scope it needs in its `_meta.autopilot.requiredScopes`
field, so discovery returns the permission before a call is made.

<!-- generated:mcp-tools -->
| Tool | Scope | Tokens | Writes | What it does |
| --- | --- | --- | --- | --- |
| [`list_projects`](portal/reference/mcp-tools.md#list_projects) | `project:read` | `client`, `run`, `device` | no | List the projects this client may read. |
| [`read_project`](portal/reference/mcp-tools.md#read_project) | `project:read` | `client`, `run`, `device` | no | Read one project's identity, ticket summaries, active workstreams and pending approvals. |
| [`list_tickets`](portal/reference/mcp-tools.md#list_tickets) | `ticket:read` | `client`, `run`, `device` | no | List a project's tickets with status, progress and delivery links. |
| [`read_ticket`](portal/reference/mcp-tools.md#read_ticket) | `ticket:read` | `client`, `run`, `device` | no | Read one ticket, including its objective, acceptance criteria, workstreams and latest result. |
| [`list_notes`](portal/reference/mcp-tools.md#list_notes) | `note:read` | `client`, `run`, `device` | no | List a project's rough notes with id, title, status, a short excerpt and updated time. |
| [`read_note`](portal/reference/mcp-tools.md#read_note) | `note:read` | `client`, `run`, `device` | no | Read one note's full body and state. |
| [`create_note`](portal/reference/mcp-tools.md#create_note) | `note:create` | `client`, `run`, `device` | yes | File one raw note in a project. |
| [`propose_work`](portal/reference/mcp-tools.md#propose_work) | `work:propose` | `client`, `run`, `device` | yes | Ask Autopilot to start work on an eligible ticket. |
| [`create_project`](portal/reference/mcp-tools.md#create_project) | `project:create` | `client`, `run`, `device` | yes | Create a new project with a name and optional description, optionally attaching one repository by its remote URL. |
| [`workstream_status`](portal/reference/mcp-tools.md#workstream_status) | `project:read` | `run`, `device` | no | The state of the workstream a run belongs to: its objective, branch, change request, checks and recent events, as lines and as structured state. |
| [`open_pull_request`](portal/reference/mcp-tools.md#open_pull_request) | `work:propose` | `run`, `device` | yes | Ask the platform to open or update the pull request for a run's branch, with this title and body. |
| [`add_image`](portal/reference/mcp-tools.md#add_image) | `work:propose` | `run`, `device` | yes | Publish a screenshot or other image on a run's workstream, where the user sees it. |
| [`delegate`](portal/reference/mcp-tools.md#delegate) | `work:propose` | `client`, `run`, `device` | yes | Start a new workstream in the project for another agent to carry out, with its own branch and run. |
| [`list_reports`](portal/reference/mcp-tools.md#list_reports) | `project:read` | `client`, `run`, `device` | no | The work you delegated, newest first, each with its workstream, branch and change request and one report per ending: done, failed, stalled or cancelled, with a summary. |
| [`update_steps`](portal/reference/mcp-tools.md#update_steps) | `project:read` | `run`, `device`, `turn` | yes | Names the steps of this run's own plan, such as "Restart replica" and "Verify after restart", which the project shows next to the work with their times. |
| [`report_update`](portal/reference/mcp-tools.md#report_update) | `project:read` | `run`, `device`, `turn`, `breakout` | yes | Sends the project manager who follows this work an update while it goes on: a finding they should know now, a change of plan, or what you wait for. |
| [`read_playbook`](portal/reference/mcp-tools.md#read_playbook) | `project:read` | `client`, `run`, `device` | no | The commands the project's playbook records for setting up, running, building, testing and capturing the app, as verified by earlier runs. |
| [`list_vault_files`](portal/reference/mcp-tools.md#list_vault_files) | `project:read` | `client`, `run`, `device` | no | The files the project keeps in its vault (path, repository, size, checksum and when they changed). |
| [`read_vault_file`](portal/reference/mcp-tools.md#read_vault_file) | `project:read` | `client`, `run`, `device` | no | One vault file. |
| [`list_devices`](portal/reference/mcp-tools.md#list_devices) | `project:read` | `client`, `run`, `device` | no | The computers and other devices work can run on, with what each has: its system, toolchains, Docker, harnesses and declared access, each marked as measured or declared, and which desktop drivers its host has ready. |
| [`ask_user`](portal/reference/mcp-tools.md#ask_user) | `work:propose` | `run`, `device` | yes | Ask the user something that only they can decide, with options to choose from or for an answer in words. |
| [`read_answer`](portal/reference/mcp-tools.md#read_answer) | `work:propose` | `run`, `device` | yes | What the user answered to a question of `ask_user`: `pending` while nobody has, `answered` with the option they chose and what they wrote, or `declined` when they leave it to the agent. |
| [`switch_computer`](portal/reference/mcp-tools.md#switch_computer) | `work:propose` | `run`, `device` | yes | Move the run to a computer that has what the work needs. |
| [`attach_device`](portal/reference/mcp-tools.md#attach_device) | `work:propose` | `run`, `device` | yes | Give the run a phone for as long as it needs it: an Android emulator or iOS simulator that Autopilot keeps, or a connected phone that the user lets agents use. |
| [`detach_device`](portal/reference/mcp-tools.md#detach_device) | `work:propose` | `run`, `device` | yes | Give back the phones the run holds, or its place in line for them. |
| [`use_device`](portal/reference/mcp-tools.md#use_device) | `work:propose` | `run`, `device` | yes | One step on a phone, emulator or simulator the run holds, carried out by the computer it is on: install an app, launch it, list what is on the screen, tap, type, take a screenshot, record the screen, read the logs, or erase an emulator or simulator. |
| [`run_on_device`](portal/reference/mcp-tools.md#run_on_device) | `work:propose` | `run`, `device` | yes | Runs one shell command on another of the user's computers while the run stays where it is, and answers with its output and exit code. |
| [`link_device`](portal/reference/mcp-tools.md#link_device) | `work:propose` | `run`, `device` | yes | Opens the connection that `ap device exec`, `shell`, `cp` and `forward` use, for a program that speaks it: a WebSocket path and a token that works once, within 30 seconds. |

The full descriptions and input schemas are in the [MCP tool reference](portal/reference/mcp-tools.md).
<!-- /generated:mcp-tools -->

The scopes a grant can hold:

<!-- generated:mcp-scopes -->
| Scope | Shown as | In a new grant |
| --- | --- | --- |
| `project:read` | Read project state | yes |
| `ticket:read` | Read ticket state | yes |
| `note:create` | Create project notes | yes |
| `note:read` | Read project notes | yes |
| `work:propose` | Propose or start eligible work | yes |
| `project:create` | Create new projects | no: turned on per client |
<!-- /generated:mcp-scopes -->

`project:create` reaches beyond the project it is granted on (the new project
gets the same scopes as the grant that allowed the call), so a new client never
has it: a person turns it on for one client on purpose.

A grant is per client and per project. A client can be created and granted in
one step from a project's **Agents** tab, or with the settings endpoints:

<!-- generated:routes /api/mcp -->
| Route | What it does |
| --- | --- |
| `GET /api/mcp` | Describe the MCP endpoint |
| `POST /api/mcp` | Call the MCP endpoint |
| `GET /api/mcp/calls` | List MCP tool calls |
| `GET /api/mcp/clients` | List MCP clients |
| `POST /api/mcp/clients` | Create an MCP client |
| `PUT /api/mcp/clients/{id}/grants/{projectId}` | Set a client's scopes on a project |
| `DELETE /api/mcp/clients/{id}/grants/{projectId}` | Remove a client's grant on a project |
| `POST /api/mcp/clients/{id}/revoke` | Revoke an MCP client |
| `POST /api/mcp/clients/{id}/rotate` | Rotate an MCP client's token |

Parameters, request bodies and every response: [mcp.yaml](api/mcp.yaml) in the API reference.
<!-- /generated:routes -->

The settings endpoints use the existing single-user local API boundary. They do
not change the project's autonomy, worker limit, harness assignment or tracker
configuration.

## Connect a client

1. Create a client and its token, either in a project's **Agents** tab or
   with the settings route. The token (`apmcp_…`) is in the answer once and
   never again:

   ```sh
   curl -s -X POST http://127.0.0.1:3001/api/mcp/clients \
     -H 'content-type: application/json' \
     -d '{"name":"Claude Code","projectId":"proj_notes"}'
   # {"ok":true,"client":{"id":"mcp_…","tokenPrefix":"apmcp_…","grants":[…]},"token":"apmcp_…"}
   ```

   With `AUTOPILOT_API_TOKEN` set, this call needs the operator token like any
   other settings route; the MCP endpoint itself takes only client tokens.

2. Point the client at `POST /api/mcp` with the token as a bearer header. For
   Claude Code:

   ```sh
   claude mcp add --transport http autopilot http://127.0.0.1:3001/api/mcp \
     --header "Authorization: Bearer apmcp_…"
   ```

   Any client that speaks MCP over HTTP works the same way. To try it by hand:

   ```sh
   curl -s -X POST http://127.0.0.1:3001/api/mcp \
     -H "authorization: Bearer apmcp_…" -H 'content-type: application/json' \
     -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_projects","arguments":{}}}'
   ```

A tool the client may not use answers with `isError: true` and a sentence
saying why; a missing or revoked token is `401` before any method runs.

## Run and device tokens, and the `ap` command

The same endpoint answers these kinds of token:

- **MCP client token** (`apmcp_…`): the grants above decide what it reaches.
- **Run token**: the token a run already holds. It reaches its own project,
  with every scope, and can act on its own run (`workstream_status`,
  `open_pull_request`, `add_image`), ask the user something (`ask_user`,
  `read_answer`), move it to another computer
  (`switch_computer`), start other agents (`delegate`) and read how that work
  ended (`list_reports`).
- **Device token** (`apdev_…`): every connected worker gets one in its
  `hello.ok` and writes it next to an `ap` command in `bin/` under its data
  folder. The token reaches the projects of the runs that worker process holds,
  and acts on one of them when the call names its `runId`. It is fenced the
  way a lease is: each hello revokes the runtime's earlier tokens, and a token
  reaches only leases taken by its own worker process, so a restarted worker
  never acts through its old process's lease.
- **Turn token**: the token of a running review or discovery turn. It calls
  `update_steps` and `report_update` for that turn, and nothing else. Each pass
  of a turn has its own token, which ends with the pass.
- **Breakout token**: the token of a breakout's own agent while its turn runs.
  Of these tools it calls only `report_update`. Its planning tools are apart
  from this endpoint.

A tool is open to a turn or a breakout only when its `holders` name them.

Client, run and device tokens read vault files. For a run or device token, `read_vault_file`
answers with the file still encrypted and the vault key sealed to the token's
computer, and `ap vault read` decrypts it there. An MCP client token has no
computer of its own, so the server decrypts the file with the credential
broker's sealed copy of the vault key and answers with the contents; when no
broker key is sealed, the server holds no key and says so.

Run and device tokens also create projects (`create_project`) without a grant.

`ap` is the one command for all of this. Inside a run it is on PATH next to
`autopilot` (they are the same command) and uses the run's token. Outside a
run it uses the device token from the folder it sits in, or an MCP client token
in `AP_TOKEN` (with `AP_URL`). "`ap setup`" below puts it on your own PATH; a
made device has it there from its first connection.

```sh
ap tickets                       # the project's tickets
ap delegate --title "Document ap" --objective "…"
ap ask "Test the camera on what?" --option "Emulator: no real camera" --option "Physical device"   # the user decides
ap ask --wait apv_…              # keep waiting for the answer
ap reports                       # how the work you delegated ended, and what is still open
ap steps set "Restart replica" "Verify after restart"   # this run's plan; optional
ap steps start "Restart replica" # also done, fail, skip and add, with --detail "…"
ap report --update "The replica lags 40 s, so I wait."   # tells the PM; the work goes on
ap delegate --title "Sign the app" --needs "macos,xcode>=16"   # it waits for such a computer
ap playbook show                 # the commands earlier runs verified
ap test                          # runs the playbook's test command here
ap app run | ap app capture      # runs the playbook's run / capture command
ap vault list | ap vault read .env --out .env
ap device list                   # the computers, and what each one has
ap device list --needs "macos,xcode>=16"   # and whether each one fits
ap device list --needs "android-device,physical"   # which computer has such a phone
ap env switch --needs "macos,xcode>=16" --why "the app only builds there"   # move this run
ap device attach --needs "android-device>=15"   # an emulator for this run, and how to reach it
ap device attach --needs "ios,physical"          # a real iPhone instead of a simulator
ap device install app.apk | ap device launch com.example.app
ap device ui | ap device tap 540 1200 | ap device type "hello"   # list the screen, then use it
ap device screenshot --out shot.png | ap device record --for 20s | ap device logs --follow
ap device detach                 # give it back; what the run installed is removed
ap device exec gpu-box -- nvidia-smi          # one command on another computer; the run stays here
ap device shell gpu-box                       # a shell there
ap device cp ./model.bin gpu-box:/tmp/        # files and folders, both ways
ap device forward gpu-box:8080                # a port there, as a port here
ap status --run run_…            # a run's state, with a device token
ap mcp                           # the same tools to a local MCP client over stdio
```

`ap ask` is for what only the user can decide. The question waits in their list
of things to decide, with the options as answers and room for another one. The
command waits up to 100 seconds and then says how to go on: `ap ask --wait` waits
longer, and a run with nothing left to do ends its turn, since the answer starts
its next one. Asking the same again gives the same question and its answer.

Quote `--needs`: a shell reads a bare `>` as a redirect.

`ap env switch` moves the run that calls it to a connected computer that has
what `--needs` names. It answers when that computer has the branch checked
out; the agent then ends its turn, and the run continues there with its
commits, its uncommitted changes and its conversation. Ignored files,
installed dependencies and running servers stay behind. When nothing fits or
the move fails, the run stays where it is and the answer says why
([server.md](server.md), "Moving a run to another computer").

`ap device attach` waits its turn when another run has the phone. On the
phone's own computer plain `adb`, `xcrun simctl`, `xcrun devicectl` and what
builds on them work as always, and `adb` shows only what this run holds or
started itself. An Android phone on another computer is in the run's `adb` too,
more slowly. The first emulator or simulator of a kind takes a few minutes to
make; it is then kept, and cleaned after each run. Agents use
only phones the user allowed, sign apps with what is on that Mac already, and
ask before they register a phone or create a certificate
([server.md](server.md), "Phones on USB" and "Emulators and simulators").

`ap device exec`, `shell`, `cp` and `forward` use another computer by its name or
id without moving the run. One word after `--` is a line for that computer's
shell, more are a program and its arguments. The exit code is the command's own,
or 255 when the computer could not be reached. Everything ends with the run's
turn, and a command also ends when the `ap device exec` that started it does, so
keep that running for a server you want to use. A computer declared `shared` or
`production` is asked for once per run. An iPhone, iPad or simulator can only be
used from the Mac it is on ([server.md](server.md), "Using another computer
without moving").

In a container, where the run's `adb` address of the computer around it is out of
reach, `ap device forward <phone>` opens one and prints the `ADB_SERVER_SOCKET` to
use.

`ap mcp` relays an MCP client's JSON-RPC on stdin to this endpoint, so a
harness that only speaks stdio MCP gets the same tools. It reads its token
again for every request, so it keeps working when the worker reconnects.

### In a run

Every run starts its harness with Autopilot's MCP server, `ap mcp` with the
run's token, and with the project's servers of the agent's role
([below](#the-projects-servers-by-role)). They are added to what the user
configured, for that run only; the user's own files are not changed:

| Harness | How the run gets them | What it says of a project's server |
| --- | --- | --- |
| Claude Code | `--mcp-config`, a file only you can read | that it started, or did not |
| Codex | `-c mcp_servers.<name>.…`, with secrets in the environment | nothing |
| OpenCode | `OPENCODE_CONFIG_CONTENT`, which OpenCode merges over the user's files | nothing |
| Grok | a home for the run that links the user's, with its own `config.toml` | that it started |
| Antigravity | a plugin folder given with `--add-dir`; Antigravity shows each server under the plugin's name and its own | nothing |
| DeepSeek | an overlay given with `--patch` | nothing |

What a harness says is what the MCPs tab shows as the server's last check. A
server the harness says nothing about keeps the state it had.

Autopilot's own server is called `autopilot`. When the user already has it
under another name, the run uses that name, so the tools are not there twice.
When a server of the user's that has nothing to do with Autopilot is called
`autopilot`, ours is `autopilot-2`. Two entries are left as they are: in Codex
one with a `url`, because Codex refuses to start when a command is laid over
it, and in Antigravity any entry for Autopilot, because it cannot override one.

A project's server is called by its name in lower case, at most 32 characters.
When the user has a server with that name, both are there and the project's is
`<name>-2`.

On Windows, Grok gets no servers for the run, neither ours nor the project's,
and the run says so. Codex and Grok start working before their servers have
connected; Codex tells the model when ours is there. In Codex, two servers that
take a secret from the same variable get the same value.

### The project's servers, by role

A project's own MCP servers (its MCPs tab, or a server the PM proposes) are
given to agent roles, not to harnesses. A role has its servers on whatever
harness it runs, and a run gets exactly the servers of its role:

| Role | Who has it |
| --- | --- |
| `pm` | the project manager's chat and its breakouts |
| `engineering` | the runs that work on a workstream or release it |
| `design` | the design agent |
| `canvas` | the canvas agent |
| `discovery` | discovery, and every investigation |
| `review`, `debt`, … | the agents of an installed plugin's workflow nodes, by the first part of the node's `capability` |

`agent_role` in `crates/contracts/src/agent_roles.rs` is the one place that
says which role a chat, a run or a workflow step has. The Head of Product has
none, because it belongs to no project.

A role controls only what Autopilot adds. The servers you set up in a harness
on your own computer are not Autopilot's to give or take: every role that runs
on that computer has them.

Access used to name harnesses. When the server starts, it gives each such
server to the roles that ran on the harness in the project, and to those its
settings let run on it, and logs what it changed. Design is not among them,
because it never had a project's servers.

### `ap setup`

For your own terminal and harnesses, run this once with the `ap` of this
computer's worker (its log names the path):

```sh
~/.autopilot/runtimes/rt_local/bin/ap setup
```

It writes `~/.local/bin/ap`, puts that folder on your PATH in your shell's
profile when it is not there, and adds Autopilot's MCP server to every harness
it finds that starts. It only adds: a harness that has the server is left
alone, another program called `ap` is not overwritten, and running it again
changes nothing. To undo it, delete `~/.local/bin/ap` and the line marked
``Added by `ap setup` ``, and remove `autopilot` in each harness (for example
`claude mcp remove autopilot`).

These entries use the worker's device token, so they reach the projects of the
runs that worker holds. For other projects, give the entry `AP_TOKEN` (an MCP
client token) and `AP_URL` (this server's address) in its environment; `ap setup`
leaves an entry that is there alone. Inside a run the run's token is used
whatever the entry says.

## Autonomy and eligibility

`propose_work` does not invent a start path. It records a `delegate` action in
the project's `External agents` planning conversation and calls the same
application path as a PM proposal:

- **Delegate** autonomy may start the worker immediately through the normal
  `task.create` gate.
- **Review** and **Board** leave the proposal pending. A human approves it in the
  planning surface.
- A cancelled/done ticket, an active workstream, the project worker limit, a
  missing objective or a stale proposal is refused with a readable reason. No
  worker starts.
- `propose_work` takes no harness, account, repository, branch, approval
  decision or GitHub credential. `delegate`, open to every token with the
  `work:propose` scope, starts new work directly and may name its repository,
  harness and model.

## Hearing how delegated work ended

Every `delegate` and every applied `propose_work` is a stored delegation. It
ends in one report: `done`, `failed`, `stalled` (it stopped and nothing
continues it by itself) or `cancelled`, with a summary. `list_reports`
(`ap reports`) gives a run what its workstream delegated and a client what it
delegated, also after a restart of the server or of the agent that asked. When
someone takes the work up again, it is open again and its next ending is a new
report.

`delegate` takes a `requestKey`: the same key is the same delegation, however
often it is sent, and the answer to a repeat has `duplicate` set. Without a key,
a run that sends the same request again while the first is still open gets the
first one back.

### Updates while the work goes on

A run, or a review or discovery turn, may tell the project manager behind its
work how it is going, without ending it: `report_update` (`ap report --update "…"`, or `--update-file`). The
PM's chat shows the update and the PM gets a turn for it. How the work ends is
still reported by itself. `requestKey` makes a retry the same update; without
one, a repeat of the run's last update is that update, and the answer has
`duplicate` set. `list_reports` lists the updates of each delegation. The user
sends one with the `workstream.report` command, and from a breakout with
`POST /api/planning/breakouts/{id}/updates`. The breakout's own agent sends one
with `report_update`; closing the breakout stays with the user. Each update has
its `author`, `agent` or `user`.

## Naming the steps of the work

`update_steps` (`ap steps`) lets a run say what its own steps are, such as
"Restart replica" and "Verify after restart". It is optional: a run that never
calls it works as before. Each step has a name, a state (`pending`, `running`,
`done`, `failed` or `skipped`), an optional detail, its times and its computer.
A call names only the steps that are new or changed, and `replace` makes the
list the whole plan. The server fills in the times, and the run's computer
unless the call names another. The plan is stored as the event `run.steps` and
is shown on the run, its workstream (`steps`, `liveStep`) and its ticket's card
(`liveStep`). A review or discovery turn names its steps the same way; they are
on the turn's own workstream, and a later pass of the turn goes on with them.

## Attribution and audit

- Every authenticated tool call writes an `mcp_calls` row with the client id,
  client name, project, tool, request key, outcome and a bounded detail object.
- Notes created through MCP use `captured_via = 'mcp'` and
  `created_by = 'mcp:<client id>'`.
- A work proposal stores the client on `planning_actions` (`actor_kind`,
  `actor_id`, `actor_name`) and records the actor on the `action.proposed`
  event. The resulting run's events use `mcp:<client id>` as the actor.
- Clients, grants and audit rows are visible in the project's **Agents** tab.

## Idempotency

`create_note` and `propose_work` require a caller `requestKey`. Repeating the
same key returns the note/proposal already created instead of duplicating it.

## Non-goals

MCP deliberately does not expose SQL, the shell, arbitrary REST routes,
harness or forge credentials, tracker sync triggers or approval decisions. It is one scoped surface over the existing PM permissions, not a
second control plane.
