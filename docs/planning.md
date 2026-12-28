# Planning project manager

Planning is a persistent project-manager conversation with the same palette,
controls, type scale and resizable panes as Engineering. The right-hand panel
of the Conversation tab is **In flight**: the project's initiatives (see
Initiatives below). A proposal that needs a decision is a card in
the conversation with Apply change and Dismiss; there is no separate decision
panel or Decisions tab, and the PM prompt says so. The full planning board is the
Board tab.

## Execution model

PM conversations, turns, events and proposals have their own tables. They do not
create code branches or PRs. A turn uses an online, allowed native harness and the
project's assigned harness account. It runs in one scratch directory per
conversation with a per-turn capability token.

A PM or breakout conversation resumes its harness session
(`apps/server/src/domain/harness_session.rs`, `planning_turns.rs`). Each turn records the session the
harness reported on its turn row (`chat_turns.data.session`). The next turn on
the same computer, harness and account resumes that session. It receives only
what is new since the last turn: the new messages, results of earlier proposals,
worker reports and the memory selected for the message. Every ten turns, or once
a session has been sent about 240,000 characters, the next turn compacts: it
starts a fresh session from the project brief and the recent conversation. It
also starts fresh after a change of harness, account or computer. A harness that
cannot find the session starts a new one; the resumed input tells the agent to
read `autopilot planning context --input '{"turn":"full"}'`, which returns the
brief and the recent conversation, when its context lacks the earlier turns.

A fresh session has no memory of earlier turns, so its prompt carries the last
ten user and PM messages inline (`FRESH_TURN_MESSAGES`, plus everything since
the PM's last reply), enough to resolve "that ticket". The full conversation
comes first in its context file, ahead of the brief, so a read that stops early
still has it; the agent reads the file when the recent messages do not settle
what the user means.

A fresh session starts from a project brief
(`apps/server/src/domain/planning_context.rs`) selected by relevance rather than age:
the plan and instructions; what needs a decision (pending proposals, workstreams
that are blocked, failed or asking something, with their latest reply, and
memory candidates); open tickets and active workstreams as a compact index; notes
still to shape; ready harnesses with their default model and only the account
problems or near-limit usage windows; and recent worker reports. Settled history
(closed tickets, finished workstreams, processed notes) is only counted, except
that a ticket marked done with no merged change on any of its workstreams is
listed under `board.doneWithoutMergedChange`. The brief names
`autopilot planning context`, which still returns the complete live project.
Every ticket there carries `outcome`, read from every workstream that ever
worked on it, archived and continued ones included: `landed` (with
`mergedChange`, the merged change request), `in_review`, `working`, `failed`,
`reported` (an investigation, which lands no change) or `not_started`. The brief is delivered in a scratch file whose lines stay below harness
readers' 2,000-character cap, so a long plan or message is not cut off with a
truncation marker. The runtime's normal capacity limit
also counts PM turns. The app waits for active PM turns before updating itself.

PM tool tokens are valid only for a running, unexpired lease. Completion, stop,
lease expiry and restart revoke them. Late events are rejected. A reconnect keeps
held slots; a restart fails interrupted turns honestly and retains the transcript
for a follow-up. A failed action application is never automatically retried after
an interrupted server operation; inspect the task before preparing a new action.

Planning instructions express project workflow conventions. Which nodes a project
runs, and which events move between them, is the project's workflow
(`crates/contracts/src/workflow_events.rs`), not a state machine inside planning;
tracker sync stays project-scoped,
with Linear and GitHub Issues configured on the project's Integrations tab. Native
source-state metadata remains available.

## Project policy

- Review: all mutations become pending actions.
- Board: task creation/edits may apply immediately; delegation needs approval.
- Delegate: supported actions may apply immediately within the project worker limit.

Task status changes through PM tools never invoke the board's automatic worker
start. Delegation is a separate action, rechecks active work, honors project
harness/accounts and the existing risk gate, and refuses duplicate work on an
active task. PM action application is serialized. A proposal records the task's
version; a tracker/human edit makes it stale instead of being overwritten.
Request keys make repeated messages and applied board actions idempotent. A
worker-start proposal is live only until its worker starts: approving it again
is refused, and a newer proposal for the same ticket supersedes the old card
without deleting its audit row.

## Agent tools

The worker places these on PATH for PM turns only:

```sh
autopilot planning context
autopilot planning context --input '{"taskId":"ptask_…"}'
autopilot planning context --input '{"workstreamId":"ws_…","before":1234}'
autopilot planning focus --input '{"panel":"task","taskId":"ptask_…","reason":"Review the acceptance criteria"}'
autopilot planning focus --input '{"panel":"workers","workstreamId":"ws_…","reason":"This worker needs your attention"}'
autopilot planning evidence --input '{"tiles":[{"kind":"run","workstreamId":"ws_…"},{"kind":"ci","workstreamId":"ws_…","check":"Staging tests"}]}'
autopilot planning action --input-file proposal.json
autopilot planning note --input '{"operation":"create","requestKey":"…","notes":[{"title":"","body":"A rough note"}]}'
autopilot planning initiative --input-file change.json
```

`note` is capture, not a board proposal. It writes one raw `project_notes` row
per supplied note, in order, with `captured_via = "pm-chat"`, and returns a
confirmation naming the project and every created note. The conversation
project is the default. A `#shorthand` in the note body uses the same routing
rules as the global capture control; an explicit `project`/`projectId` is
resolved against the same project aliases. An unknown or ambiguous destination
fails that note with candidates and creates nothing for it, so the PM asks
instead of guessing. A batch can partially succeed. `requestKey` plus the note
index is idempotent: retrying the same request returns the notes already filed
and only creates items that failed. Note capture never creates a ticket, starts
a worker or changes autonomy.

### Initiatives

An initiative is the PM's living account of one outcome above its tickets
(`apps/server/src/domain/initiatives.rs`, tables `project_initiatives` and
`project_initiative_events`). It is project-owned, so every conversation reads
the same record: the brief and `autopilot planning context` carry it as
`initiatives`, and the Conversation tab shows it in the **In flight** panel
beside the chat.

It composes what already exists: `ticket` and `follow_up` items link a
ticket, and `check`, `watch`, `flag` and `cleanup` items name what has to be
verified, observed or removed, each with an owner. It walks four phases,
implementation, verification, observation and cleanup, and reads at a glance
as the first open phase: In progress, Needs a check, Watching, Needs cleanup,
then Ready for sign-off and Signed off. Implementation is always required;
the other phases are required once something is tracked in them.

```sh
autopilot planning initiative --input '{"operation":"create","requestKey":"…","title":"API rate limiting","owner":"Platform","items":[{"kind":"ticket","taskId":"ptask_…"},{"kind":"check","title":"Retry-path regression","owner":"QA"}]}'
autopilot planning initiative --input '{"operation":"complete","initiativeId":"init_…","phase":"implementation","evidence":[{"kind":"pr","ref":"ws_…","note":"limiter merged"}]}'
```

The rules, the same for the PM's tool and the user's `initiative.edit`
command:

- An item or a phase is only completed with linked evidence the server
  verifies against its own records: `run` (a completed run of the project),
  `pr` (a workstream whose PR merged), `check` (a workstream whose CI
  passed), `brief` (a workstream with a completed worker report) or `ticket`
  (a Done ticket). `user` is a person's own attributed confirmation and is
  refused from the PM. Anything else is refused with what the record says,
  and nothing is written.
- A phase cannot close while one of its items is open, so a partial
  implementation keeps the initiative visibly open. A phase that was closed
  reads open again when one of its items reopens.
- Ticket status is the delivery truth. A ticket item's state is read from its
  ticket on every read; the initiative never writes `project_tasks`, and
  completing a ticket item directly is refused.
- Only a person signs off, and only an initiative that is ready. A
  signed-off initiative keeps the evidence that proved it complete and who
  signed it off; it changes again only after it is reopened.
- Every accepted change is an event naming who made it (the PM's
  conversation or the person), what it did and the evidence it linked.

A focus payload contains `panel` (`plan`, `board`, `workers`, `task`, `decision`),
`reason`, and optional `taskId`, `workstreamId`, or `actionId`. A task panel requires
a task ID. All targets are checked against the token's project/conversation. It
cannot carry URLs, scripts, arbitrary routes, or a different project ID.

An evidence payload contains one to six `tiles`. Each names a `workstreamId` of the
project and what to show of it: `run` (its latest run or workflow turn, with the step
it is on) or `ci` (the CI of its branch, or the one run named in `check`). `label`
replaces the title. The event stores only these references. Every read of the
conversation adds how the work stands then, so a tile never goes stale. The tiles
appear under the message that ends the turn.

A proposal contains `requestKey`, `reason` and `action`. Supported action kinds:
`create_task` (title, objective, backlog/planned status), `update_task` (taskId and
optional title/objective/status), and `delegate` (taskId, objective, optional repoId
and risk), and `start_investigation` (question, optional scope, title, computer,
and adapter/model/profileId like `delegate`: omitted, it runs on the project's
worker default, then normal routing; an unavailable harness or account fails the
action with its reason (with the project's harness fallback on, an unavailable
harness runs on another allowed one and the run records a "Fell back to" note), and a model or account without an adapter is refused,
as for `delegate`). An
investigation is an engineer for evidence the PM cannot get itself: it
runs as a workstream of kind `investigation` with no repository, branch or change
request of its own, so its result is the findings rather than a pull request. It is
told the project's repositories and may clone them into its scratch directory, use
`gh` and its other tools, and reach the user's systems through the project's
approved investigation targets. It follows worker-start rules (only
`delegate` autonomy applies it without the user; the worker limit applies). Its
logs show in the engineering panel marked "Investigation · no PR", its final
message is the findings report and returns to the PM as an `agent.reply` that
starts a turn, and a finished one is archived like any workstream.
Work the PM delegated comes back the same way whatever happens to it: when it
is done, approved or given up in review, fails, stalls or is cancelled, or never
starts, one `pm.report` line lands in the conversation that delegated it, also when the server restarted in
between. If that conversation is gone, the project's PM conversation gets it,
and a breakout that was handed back passes it to the conversation it came from.
The report also starts a turn of that PM as soon as it is free, and reports that
land within a few seconds of each other share one. In it the PM takes the next
step under the project's autonomy: `delegate` lets it retry or start work, with
`board` or `review` that is a card for you. A turn with nothing to do or say
leaves no message. When a turn fails, or a restart cuts it off, the PM is woken
again; after three failures in a row the conversation says so, and it is still
tried, up to an hour apart. Stop a woken turn and it stays stopped: the PM reads those
reports in the next turn you start. In a woken turn, starting a worker becomes a
card at any autonomy when the last three things this conversation delegated all
failed, stalled or ran out of review rounds since you last wrote, or when the run
it would continue is paused on a limit that only you can lift.

A new project has a review agent: the Review node of its workflow. A project from
before that keeps the workflow it has. To add the agent there, put a Review node in
the workflow and link Engineering to it on `pr.opened`, with `work.state_changed`
as the response. A ticket whose change goes there is not reported as done. The PM hears once how the review
ended:

| Outcome | What happened | What is left |
| --- | --- | --- |
| `approved` | The review agent approved the change, or a person merged it first. | Merging. That is your step; the change waits in `GET /api/pending` as `ready_to_merge`, for the commit that was reviewed. Newer commits have to be reviewed first. |
| `out_of_rounds` | The last round (3 by default) still asked for changes. | You or the PM decide how to go on. |
| `needs_person` | The review agent approved a high-risk change, or approved one without running the app. Or it could not decide or kept failing, or the change could not be opened. | You decide, with what the review found and the rounds before it. |

A change is high risk when it touches things like sign-in, database migrations, CI,
deployment or dependencies, or when its list of files cannot be read. It gets the
same reviews and rounds as any other change, but it never ends as `approved` and is
never merged by itself.

Requested changes go back to the engineer on the same workstream, with the
review's comments, and nobody is woken for that. A review that breaks off or does
nothing new for 60 minutes starts again, at most three times a round. A message to
the engineer replaces the review that runs; the new work is reviewed again. A
project without the Review node, or without a GitHub or GitLab remote, reports
`done` when the engineer finishes.

Two things wake the PM although the work has not ended: an approval the work waits
for, and a change request that could not be opened or updated outside a review.

A run that failed, stalled or paused is the PM's to resolve first. It shows up in
what waits on you, in the Dock badge and as a notification when the PM's turn is
over and nobody retried or closed the work, when three turns in a row could not
run, or when you stopped the turn. It shows up at once when no PM can act on it
alone: nobody or an MCP client or another run delegated the work, or the
project's setting is not `delegate`. The workstream itself always says that it
failed.

A new project starts with `delegate`, also one imported from Conductor, so work
an MCP client proposes there starts without a card as well. A project that was
made before that became the default and never chose stays on `review`, and so
does one whose stored setting cannot be read.

A run that pauses on a usage limit continues by itself when the limit resets, up
to three times in a row, unless the project switched that off
(`autoContinue`). Only a pause that waits for you is reported to the PM. A run
that works for 60 minutes without doing anything new is parked and reported as
stalled; resume it to go on from its last safe point. Waiting for your approval
or for another computer does not count.
`create_task`, `update_task` and refinement proposals also carry a
`designDecision` (`required` or `not_required`) and a `designReason`; the decision
is recorded on the ticket objective and shown before approval. A required decision
reuses the shipped `Needs design` path to create or link exactly one design ticket,
and an engineering start stays blocked until a human approves and pins that design.
A `not_required` decision clears `Needs design` the same way unticking it does: the
flag and any skip go, and a linked design ticket is removed when no design work has
started on it, so a worker can start without a design. Once design work has started
the decision is refused with the existing message; cancel the design ticket instead.
The PM cannot approve, pin or bypass a design gate. Inspect the returned action
status and outcome; a proposal is not an applied change. Review-mode actions also
produce a decision focus event.

### Project playbook

Every project has a playbook in its settings. The planning context carries `project.playbook`: its `state` (`missing`, `stale` or `current`), the entries set, why it is stale (repositories linked or unlinked since the PM last wrote it) and the latest changes. A missing or stale playbook comes with an instruction to work it out, either by reading the repositories or by starting a read-only investigation with `start_investigation`, and to save it with the `save_playbook` action.

`save_playbook` writes only the entries given (`toolchains`, `setup`, `run`, `runFake`, `runReal`, `build`, `test`, `capture`, `needs`, `rules`). Each saved entry is marked as the PM's, and every change by the PM, an agent or the user is logged with its time in `playbook.history` (the last 20), which the playbook editor shows. An entry the user wrote by hand is never replaced silently: the proposal waits for approval and names those entries in `overwrites`. A value that looks like a credential (a token, a private key, a password in a URL, a secret assignment) is refused for the PM and for agents alike.

## Client focus behavior

Only validated `panel.focus` events are shown. The native client renders each one
as a highlighted line in the conversation: the PM's reason and where the item
is (the approval card in this conversation, the Board tab, a ticket on the Board
tab, the Active work panel or the project plan). A focus never moves the view on
its own. Approvals are rendered inline in the conversation, and the pending
action's tool result tells the PM to point the user at that card.

A proposal to start work (`delegate`) asks "Start an engineering agent?", with Start
agent and Keep planned. It appears only while the project's autonomy leaves the
decision to the user. Once an agent has started, whoever decided it, the conversation
has an "Agent started on …" card with how the work stands, a link to it and Stop.

While a conversation shows work that is not over, the client reads it again when that
work changes, and asks the server to read unfinished CI once a minute.

Conversation history is paged (100 events, at most about 1 MB per page), with
Earlier messages and Back to latest controls. Older content is retained on the
server. Task summaries in the PM snapshot are capped at 100; the scoped context
tool loads an individual task's full body. Responses and worker events are
bounded before crossing the runtime socket.

## HTTP endpoints

- `GET/POST /api/projects/:projectId/planning`: list/create conversations.
- `PUT /api/projects/:projectId/planning/settings`: user changes project policy.
- `GET /api/planning/conversations/:id?before=<seq>`: bounded read model.
- `POST …/:id/messages`: `{text,requestId}` queues a turn.
- `POST …/:id/stop`: stop and revoke the current turn.
- `POST …/:id/actions/:actionId`: user `{decision:"apply"|"dismiss"}`.
- `POST …/:id/refinements`: start a refinement working session (a breakout holding the notes).
- `POST …/:id/refinements/:sessionId/open`: move an existing inline refinement session to its working breakout, keeping its drafts and revisions.
- `POST /api/planning/tools`: bearer-scoped `{tool,input}` for a live PM turn.

The existing single-user API boundary is unchanged; the scoped tools constrain
agent operations within that boundary, not an OS-level agent sandbox.

## Current plan and PM scope

The PM creates one high-level ticket per user outcome by default. Engineering
workers own technical decomposition once work starts. For example, adding a
GitHub Issues integration is one task, with scope and acceptance criteria.

The plan is a current project document, shared across conversations, rather than
an action list or the last response. The PM reads it; no screen shows it, and
History lists its updates. The PM replaces it with the scoped `plan`
tool: `{body, expectedRevision, summary}`. Read `plan.revision` from context
(or use 0 for the initial document). Stale revisions are rejected, so conversations
cannot silently overwrite each other's priorities. Plan updates follow the
conversation and do not grant permission to change tickets.

History describes proposals, outcomes, plan updates and turn status in plain
language. Raw shell labels and command arguments are excluded. Workers shows
only active or waiting work; completed results remain accessible through tasks.

The board supports Cancelled, including Linear's canceled state mapping. A
cancelled task retains its history and can be moved back to Planned. Starting a
worker requires reopening it. Cancelling a ticket does not cancel its existing
execution runs; stop those separately in Engineering when necessary.

The full board and the project context panel render the same card and column
behaviour. A drag persists the complete destination column; when the server
rejects a stale move, the optimistic card returns to its previous column and the
board shows the reason. Each card also has previous/next column and priority
buttons, so the board remains usable without a pointer.

Dropping an eligible engineering or design ticket into **In Progress** is the
user start action. It runs the existing start path once: a design ticket queues
one design stage, an engineering ticket creates one workstream, and a project
whose autonomy is Review or Board creates one pending execution approval
through the same gate as the composer. Delegate autonomy queues the run
directly. A second drop, a concurrent double drop or an already-active worker
returns a readable already-running state; tracker sync, a generic engineering
status write and PM board changes never reach the start path (a design ticket
keeps its explicit editor start). A cancelled ticket, a feature still blocked by
design, or a full project worker limit is refused with the reason recorded on
the card.

Task status is the delivery ledger: starting a worker moves the card to In
Progress, opening its PR/MR moves it to In Review, and only a provider-confirmed
merge moves it to Done. Finishing a run never completes the ticket by itself.
When a project has no usable tracker (not configured, disabled or failing), the
Autopilot board is the source of truth and the card, task page and Integrations
tab say so. Continued workstreams keep their `project_task_id` so a follow-up
branch still delivers the same ticket.

Project settings separate `workerAdapter` and `workerModel` (the default worker
harness for PM-started task execution) from `adapter` and `model` (PM
conversation). A ticket can also carry its own explicit harness, account and
model on the task page; that choice is recorded on the ticket and copied to
every run it starts, and choosing it never starts work. A ticket without its own
choice shows "Project default" and uses the project worker default, then the
project's normal routing policy when no worker default is set. A pinned
unavailable, unassigned or unsigned-in harness or model fails visibly through
the existing routing and account checks, naming what is missing and where to
fix it; once chosen it never silently switches to the project default or the
PM's harness. A retry keeps the harness it ran on unless the ticket's choice was
deliberately changed, and the new run records the change. The PM can set the
same fields on a `delegate` action; omitting them honors the ticket's saved
choice. A `delegate` or `start_investigation` naming a model or account without
its adapter is refused when proposed instead of dropping the choice.

The PM composer's **Harness** and **Model** fields override the conversation
settings without leaving the chat. Each turn records the pair it ran with, so
the History tab and the failure banner show which model failed; the project
default stays untouched. Changing the harness clears a model saved for the
previous harness. The same controls appear beside the design composer so a
failed design stage can be retried on another model without leaving the review
transcript.
