# Does the lifecycle run through the project's workflow?

> **Status:** research findings for #691, 2026-12-09. No code was changed.
> Read from `main` at `f83c88d6`. Line numbers are from that commit.
>
> **Update (#939):** items 1, 2, 4 and 5 below are done. Every ticket-backed
> `task.create` (delegate; the New-task window and Canvas with `ticket`)
> starts through `board_start`. In-run discovery is off when the entry's
> `ticket.ready` reaches a Discovery node. A plugin design node takes design
> ticket starts. Review gets pull-request CI with the workstream id, posts
> approvals and applies `boardStatus`. It sends requested changes back as
> `work.state_changed` with `returnTo` along a Review → Engineering link, up
> to `max-rounds`. `design.approved` is emitted at handoff and starts the
> implementation ticket. Items 3 and 6–9 remain.

The question came from a project whose workflow lists a Discovery node and a
Review node, with no sign that either ever ran. Short answer: **the workflow
graph only drives a few edges of the lifecycle.** Starting work, design
handoff and merging are mostly hard-coded paths. Some of them skip the graph
completely. Others only use it as a yes/no topology check. The two plugin
nodes are reached on only one path each (a board drag, and a PR the platform
opens). Even when they do run, they leave almost nothing a user can see.

## 1. The lifecycle as it runs today

Legend: **WF** means the step is delivered along the project's links
(`deliver_workflow_event`, `apps/server/src/domain/workflow_dispatch.rs:86`).
**Gate** means the graph is only checked for whether a link exists, and the
step itself is fixed code. **HC** means hard-coded, with the graph never
consulted.

### 1.1 Ticket → engineering start

There are six ways a feature ticket gets a worker. Only the board's start
offers the ticket to the workflow.

| Entry point | Path | Kind |
|---|---|---|
| Drag a card to In Progress (native board) | `projectTask.reorder` (`apps/native/plugins/planning/src/board/drag.rs:87`) → `board_commands.rs:517` `auto_start` → `board_start.rs:254-276`: `ticket.ready` from the entry node, then `discovery_gate` (`workflow_dispatch.rs:291`) | **WF** |
| Voice "start ticket" | `voice_tools.rs:462` → `board_start::start_project_task` | **WF** |
| Repo switch, investigation hand-off | `run_completion.rs:468,546` → board start with `from_workflow: false` | **WF** |
| PM **delegate** action (Project Lead, any autonomy) | `planning_actions.rs:912-942` builds `task.create` → `hosted_commands.rs:100` → `tasks::create_task` (`tasks.rs:271`) | **HC: skips the workflow, design gate, discovery gate and tracker claim** |
| New-task composer (native) | `apps/native/kit/src/new_task.rs:167` `task.create` | **HC** |
| Canvas "commit draft" | `apps/native/plugins/canvas/src/draft.rs:44` `task.create` | **HC** |
| Repo switch of an un-ticketed workstream | `run_completion.rs:518` `create_task` | **HC** |

What the workflow decides on the WF path (`board_start.rs:254-276`):

- The entry node (Planning) emits `ticket.ready`. When no link reaches a
  `discovery` node, `Gate::Passthrough` lets the board create the task
  itself. The Engineering node is **not** called for this. The delivery only
  proves that a link to Engineering exists, so this is a **Gate**.
- When a link reaches a `discovery` node, the start stops with "Discovery is
  inspecting this package". The discovery plugin queues a node turn
  (`plugins/discovery.rs:414`). Its result is emitted as `ticket.ready` from
  the discovery node. Engineering's built-in handler
  (`workflow_dispatch.rs:152`) then runs the board start again with
  `from_workflow: true`. This is the one fully workflow-driven start.

After the gate, every step is fixed code in `board_start.rs`: the design
block (`:325`), the discovery decision block (`:330`), the capacity check
(`:334`), the tracker auto-start setting and claim (`:339-369`), the approval
from autonomy (`:371`) and `create_task` (`:396`).

### 1.2 In the engineering run

| Step | Where | Kind |
|---|---|---|
| Harness/model choice | `tasks.rs` `create_task_continuing` reads request → ticket → planning settings. The Engineering node's own `harness` setting is never read (only node turns use `node_turn_harness`, `task_worker.rs:118`) | **HC** |
| **In-run discovery** | `workstream_grant.rs:633` always grants `discovery.record` to engineering. `:759` `prepare_discovery_run` (`domain/discovery.rs:395`) appends the discovery prompt to any ticket without a settled record | **HC, regardless of the workflow** |
| Tools, playbook, investigate, desktop, memory | `workstream_grant.rs:622-760` | HC (plugins can add tools and instructions) |
| Run completion, verify steps, repo switch, follow-ups | `run_completion.rs`, `verify_steps.rs` | HC |

### 1.3 Design

| Step | Where | Kind |
|---|---|---|
| PM asks for a design | `design_requests.rs:300` delivers `design.requested`. Built-in Design/Canvas handler `design_tickets::ensure_design_ticket` (`workflow_dispatch.rs:103`) | **WF** |
| Starting a design ticket | `board_start.rs:278-322`. A `kind = design` ticket goes straight to `start_design_ticket`. It is never offered to the workflow, and the node's harness is not used | **HC** |
| Design approved → implementation | `design_stage.rs:649` and `:1217` `attach_pinned_spec_to_implementation` (`design_tickets.rs:235`): pins the spec on the feature ticket and leaves it in the backlog. **`design.approved` is never emitted anywhere.** | **HC** |
| "Does an approved design reach engineering?" | `design_handoff.rs:321` and `routes/canvas.rs:374` only look at whether the links exist | **Gate** |

### 1.4 Pull request → review → merge

| Step | Where | Kind |
|---|---|---|
| Open the PR when the run ends | `run_completion.rs:417` → `workstream_lifecycle.rs:392` `auto_open_change` → `open_change_for` | HC |
| Announce it | `workstream_lifecycle.rs:312` `pr.opened` and `:425` `pr.updated`, sent from the Engineering node (`publish_change_event`, `:330`) | **WF** |
| PR CI red | CI plugin → `ci.failed` from the Engineering node → `domain/ci_responder.rs` | **WF** (the model to copy) |
| PR CI green | **No event.** `ci.status_changed` is only published for the default branch (`plugins/ci_responder.rs:1097`), and its payload has no package id (`:527`) | missing |
| Review merges | `plugins/review.rs:214` via the forge | WF, but see §2.2 |
| Human merge / merged on the forge | `workstream.integrate` or the change-sync poller → `integration.rs:390` `pr.merged` (tech-debt subscribes) | **WF** |
| Ticket → In Review / Done | `advance_project_task_for_delivery` in `workstream_lifecycle.rs:308` and `integration.rs:386`. The review's `boardStatus` is stored but never applied | HC |

### 1.5 Events the catalogue declares but nothing emits

`design.approved`, `work.reported` (the response on the default
Planning→Engineering link) and `direction.proposed`. None of them appears in an
emitter in `apps/server/src`. The editor still lets a user draw links on them,
and those links never carry anything.

## 2. Why the Discovery and Review nodes show no evidence

### 2.1 Discovery

Discovery runs only when **all** of these hold:

1. **The ticket is started by a board drag (or voice).** The usual way work
   starts is the Project Lead's `delegate` action, which calls `task.create`
   directly (`planning_actions.rs:942`) and never emits `ticket.ready`. The
   New-task composer and Canvas do the same. On every one of these starts,
   the engineering run does discovery **itself**, through the in-run prompt
   (`workstream_grant.rs:759`). The judgement the user does see comes from
   that hard-coded step, not from the node.
2. **The link starts at the entry node.** The board sends `ticket.ready` with
   the entry (Planning) as source (`board_start.rs:256`). A link into
   Discovery from any other node is not matched. A Design→Discovery link on
   `design.approved` (what `plugins/discovery/DESIGN.md` describes) never
   fires, because `design.approved` is never emitted (§1.3).
3. **Discovery links on to Engineering with `ticket.ready`.** Without that
   link, a `ready` verdict stops with "no link that carries ticket.ready to an
   engineering node" (`workflow_dispatch.rs:318`).
4. **The ticket is a feature, not a design ticket** (`board_start.rs:254`).

When it does run, the evidence is easy to miss. The node turn is stored in
`node_turns`, which no API route or native view lists. The card shows only
`lastStart`'s "Discovery is inspecting this package". The verdict is written to
`project_tasks.discovery`, which is the same record the in-run discovery
writes, so a user cannot tell which of the two produced it.

### 2.2 Review

`pr.opened` reaches the Review node only when the PR is opened by the
platform at run end and the link starts at the **Engineering** node (the
source of `pr.opened`, `workstream_lifecycle.rs:347`). When it does arrive,
the review turn is queued. Then:

- **An approval does nothing a user can see.** `pr.opened` carries no `ci`
  field, so CI counts as `none`. A verified approval then lands in `Approved —
  not merged until CI is green` (`review_route.rs:577`). No event will ever
  bring a green PR CI: `ci.status_changed` only fires for the default branch,
  and the review rejects it anyway because it carries no package id
  (`review.rs:114`). Nothing is posted on the PR, the board status is not
  changed, and the PR waits for a human merge as if Review were absent.
- **"Request changes" is the only visible output** (a PR comment,
  `review.rs:206`). The `ticket.ready` it sends back has no `taskId` and no
  `fromDiscovery`/`start` (`review.rs:210`). Engineering's handler ignores it
  (`workflow_dispatch.rs:152-165`), so no follow-up run starts.
- **Its `work.state_changed` reaches nobody.** Planning acts only on a payload
  with `taskId` and a discovery `verdict` (`workflow_dispatch.rs:243`).
  Engineering subscribes to the event but has no handler for it.
- **Its audit trail is invisible.** The decision log lives in
  `plugin_storage` (`review.rs:245`). The turn is a `node_turn` and writes
  nothing to the workstream timeline. `plugin_log` prints only to the
  server's stdout (`plugins/native.rs:101`). The plugin "has no screen of its
  own" (`plugins/review/plugin.json`).
- Any PR the agent opens itself, or that is opened outside run completion,
  never produces `pr.opened`.

### 2.3 Common to both

`deliver_workflow_event` returns its deliveries to the caller and stores
nothing. There is no record that an event was emitted, which links it took,
or which handler answered. A misrouted link and a node that ran quietly look
the same from the app.

### 2.4 Confirming on the user's project

These conclusions come from the code. A read-only request to the user's
computer, to see the stored workflow and the `lastStart` of a recent ticket,
was still waiting for approval when this report was written. To confirm,
check:

- `projects.configuration->'workflow'->'links'`: is there an `entry → discovery`
  `ticket.ready` link, a `discovery → engineering` `ticket.ready` link and an
  `engineering → review` `pr.opened` link?
- `select agent, status, count(*) from node_turns group by 1,2`: are there any
  `autopilot.discovery/agent` or `autopilot.review/agent` rows?
- `project_tasks.sync_state->'lastStart'` on recent tickets: `trigger:
  "drag"` or absent (a delegate)?
- `plugin_storage` rows for `autopilot.review`, collection `log`.

## 3. Hard-coded paths to migrate, by impact

1. **PM delegate, the composer and Canvas all start through `task.create`.**
   This is the main way work starts, and it skips discovery, the design gate,
   the discovery decision block and the tracker claim. Route `delegate` (and
   the composer and Canvas when a ticket is linked) through
   `board_start::start_project_task`, the way voice already does. Keep
   `task.create` for ad-hoc work with no ticket.
2. **In-run discovery runs whatever the workflow says.** Once (1) lands, grant
   `discovery.record` and the prompt only when the workflow has no `discovery`
   capability on the `ticket.ready` path. When the project has a Discovery
   node, the node is the only judge. This keeps today's behaviour as the
   preset default (as `plugins/discovery/DESIGN.md` intends) and stops the two
   from competing.
3. **Make workflow activity visible.** Persist each delivery (event, from, to,
   handler answer) and each node turn as events on the ticket's or
   workstream's timeline, and list node turns in the Run/ticket view. Without
   this, every remaining gap is invisible.
4. **Review has no way to finish.**
   - Publish PR-branch CI as `ci.status_changed` with the package id
     (`workstreamId`), scope `pull_request`, from Engineering.
   - Have the review's `ticket.ready` carry `taskId` and a marker Engineering
     acts on (a continuation on the same workstream, like the CI fix's
     `ci.failed`).
   - Apply `boardStatus`.
   - Post the review summary on the PR for approvals too.
5. **Design handoff does not emit `design.approved`.** Emit it from the Design
   or Canvas node in `attach_pinned_spec_to_implementation`'s callers. The
   Engineering (or Discovery) handler then starts the implementation ticket
   through the board start. `approved_design_reaches_engineering` then
   describes something that actually happens.
6. **Design tickets never go through the graph.** `board_start.rs:278` starts
   them directly. Deliver them as `design.requested` (or a `ticket.ready` the
   Design container handles), and use the Design node's harness.
7. **The Engineering node's harness and options are ignored for workers.**
   Read the node's `harness` in `create_task_continuing` the way
   `node_turn_harness` does, after an explicit request.
8. **Dead catalogue events.** Remove `work.reported` and `direction.proposed`
   from the default links and the editor until something emits them, or emit
   them: `work.reported` at run completion, `direction.proposed` from the
   Planning→Canvas proposal.
9. **Fixed steps after the gate** (capacity, tracker claim, approval by
   autonomy) can stay as platform policy. They do not need to be nodes.

### Recommended approach

The CI responder already shows the right pattern: detection in a plugin, with
each effect delivered along a link and handled by the owning container
(`plugins/ci_responder.rs` header). Apply it in this order:

- **First, one start path.** Every ticket-backed start goes through
  `board_start::start_project_task`, which offers `ticket.ready` (item 1). This
  alone makes a Discovery node run for PM-delegated work.
- **Second, observability** (item 3), before the remaining migrations. Each of
  them can then be verified in the app, not only in tests.
- **Third, close the loops that end in nothing**: review's CI/changes/board
  (item 4) and `design.approved` (item 5). After that, the topology checks in
  `design_handoff.rs` and `canvas.rs` check something that runs.
- **Fourth, gate the built-in fallbacks on the graph** (item 2 for discovery,
  item 6 for design), so the preset keeps today's behaviour and an opted-in
  node replaces it rather than running beside it.

Each step can ship on its own, with a parity test along the lines of the
existing `the_preset_routes_todays_flows` (`workflow_events.rs:571`). That
test asserts that every emitted event in a lifecycle reaches the node the
links name.
