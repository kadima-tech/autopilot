# Unified Chat module

Status: the backend is unified. The contract (`crates/contracts/src/chat.rs`)
and prompt parts (`crates/contracts/src/prompt_parts.rs`) exist, every chat is
stored in `events` (S1), the worker runs every surface through one chat runner
on worker protocol v2 (C4, C5), every leased turn goes through a `TurnSource`
and PM, breakout and design turns share `chat_turns` (C6), and `chat.send`,
`chat.stop` and `chat.decide` run through one `ChatEngine` (C7). The native client reads
every chat, the workstream's included, from `GET /api/chat/:surface/:id`; its
workstream writes still go through `workstream.message`, `approval.resolve`
and `task.retry`, with `chat.stop` for Stop. Line references are at `cdd0ca1`.

## Why

Autopilot has three chats that grew separately and now duplicate the same
machinery with small, unintended differences.

| | Workstream | Planning (PM + breakout) | Design |
|---|---|---|---|
| UI | `DetailPane.tsx` timeline + `Composer` (:1116) | `PlanningWorkspace.tsx` | `DesignReview.tsx` |
| Send | `workstream.message` command | `POST /api/planning/conversations/:id/messages` | `design.message.send` command |
| Store | `runs` / `events` | `planning_turns` / `planning_events` | `design_executions`; conversation derived in `design-review.ts:375-458` |
| SSE | `kind: event` | hint `kind: planning` | hint `kind: design` |

Duplicated three times:

- Turn queue, lease, fence, heartbeat and expiry (`worker-hub.ts`,
  `planning.ts:640-722`, `design-agent.ts:34-127`).
- Harness, model and account resolution, with different fallback orders:
  `commands.ts:800-948` tries opencode first (:926), `planning.ts:569-609`
  tries codex first (:588), `design-review.ts:922-958` takes the first
  qualified harness.
- Wire messages (`crates/contracts/src`); the worker
  branches on `purpose` in seven places.
- Composers with different send keys (Enter, Return, Cmd+Enter) and three
  copies of transcript stick-to-bottom.

Feature behaviour stays in per-surface handlers: the workstream git/branch
lifecycle, PR/merge and approval gate; planning action/refinement apply and
autonomy; the design stage machine, gates and artifact validation; and each
surface's session strategy (harness resume, transcript replay, brief).

Known defects found on the way:

- Claude received the role rules twice for planning, breakout and design runs:
  once as the system prompt and again at the top of the task prompt. Fixed in
  C5: a role's `task` no longer repeats them (`prompt.test.ts`, "a two-channel
  harness gets the role rules once").
- The native `Snapshot` drops `runtimes` (`apps/native/shared/src/api.rs:222`).

## Decisions

1. **One chat store.** The existing `events` table becomes the store for every
   chat (step S1, below). Projections read stored rows the same way for every
   surface.
2. **One harness fallback order** for every chat, configurable in settings.
   Design's mode/skill-pack qualification filters candidates first; the
   scripted harness is always last.
3. **One composer keymap.** Enter sends, Shift+Enter inserts a newline,
   Cmd/Ctrl+Enter sends now (interrupting a running turn).
4. **Workstream follow-ups re-check the project's harness policy.** The
   previous turn's harness is kept only while the policy still allows it;
   otherwise the turn resolves like a new one and says why.
5. **One turn table, with workstream runs read through a view (C6).** PM,
   breakout and design turns live in `chat_turns`. Workstream turns stay in
   `runs`, and the `chat_turns_all` view reads both. See "Why runs did not
   move" below.

## Contract (`crates/contracts/src/chat.rs`)

```ts
type ChatSurface = "workstream" | "planning" | "breakout" | "design"; // zod enum
interface ChatRef { surface: ChatSurface; id: string }                // zod object
interface ChatSpec {
  surface: ChatSurface;
  harness: HarnessPolicySpec;   // allowPerTurnOverride, qualify?, inheritFromPreviousTurn
  tools: ToolGrantId[];         // pr.open, image.add, planning.{context,focus,evidence,action,plan,refine,note}
  prompt: PromptPartId[];       // see Prompt parts
  widgets: WidgetKind[];
  composer: ComposerSpec;       // attachments, queueWhileRunning, interrupt, stop, harnessPicker, placeholder
  workspace: "git-worktree" | "scratch";
  session: "harness-resume" | "transcript-replay" | "none";
  output?: { kind: "json-file"; file: string; maxBytes: number };
  activity: "full" | "intent-only" | "progress-only";
}
interface ChatEntry {
  key; seq; turnId; createdAt;
  role: "user" | "agent" | "system";
  kind: "text" | "thinking" | "activity" | "widget";
  eventType?; text?; attachments?; activity?: ChatActivity; widget?: { type: WidgetKind; data };
}
interface ChatView { ref; spec; turn: ChatTurnState | null; entries: ChatEntry[]; hasOlder }
```

`HarnessPolicySpec` has no fallback order: per decision 2 the order is global.
`WidgetKind` adds `run.progress` and `tool.call` to the first design so every
folded activity event has a renderer.

### Projection

Every projector is pure and deterministic. One core,
`chatEntriesFromEvents(strategy, rows, { live })`, works on stored rows
`{ seq, type, payload, createdAt, turnId }`: it orders by `seq`, folds the
strategy's activity types into one burst entry (live only when it is the
trailing item and the turn is running), places `anchored` entries by
`createdAt` before the first later event, and appends `trailing` entries.

| Strategy | Ports | Notes |
|---|---|---|
| `workstreamProjection` | `DetailPane` `condenseActivity`, `firstTaskPromptSeq`, `renderEvent`, `summarizeActivity`/`latestActivity`, `RunCompleted.runsWithAgentAnswer` | `runId` becomes `turnId`. The opening `task.created` becomes the user's prompt. `groupTimeline` (:1053) is unused in DetailPane and was not ported. |
| `planningProjection(context)` | `lib/planning.ts` `planningConversationEntries` plus PlanningWorkspace's card rules (:249-273, :302) | Refinement sessions without an event are anchored; pending proposals without an event trail. Both only on the newest page. |

The core also folds tool calls and keeps bursts whole:

- A later `tool.call` row with the same turn and `callId` folds into the first,
  which keeps its seq and place. The burst's count, summary and entries
  therefore see one row per call.
- A row that projects to nothing (a superseded `agent.message` draft, a
  `turn.status` row) does not split the burst around it; if it belongs to the
  burst's turn it still ends the burst's duration.

A projected page also never begins inside an activity burst: `readChat` takes
the surface's activity types and grows a page back to the burst's first row.
Projecting from the middle would make every page add another collapsible group
for the same burst as older history is loaded. The native source keeps entries
that slide out of the newest page, so a refresh only appends; `Load older` is
the only action that adds entries above them.

#### Tool calls

The `tool.call` event payload is

```ts
{ runId, name, args, ok, output,           // as before; `output` capped at 64,000 characters
  callId?: string,                         // shared by a call's two events
  phase?: "started" | "completed",         // absent on events stored before pairing
  durationMs?: number, exitCode?: number,
  range?: { start, end },                  // 1-based inclusive lines a file read returned
  edit?: { path, additions, deletions, diff } } // `file.changed`'s fields plus a unified diff, capped like `output`
```

Every harness adapter reports calls through `ToolCalls`
(`apps/worker/kit/src/tool_calls.rs`), under one rule: emit a
`started` event when the stream announces a call, emit a `completed` event
with the same `callId` when its result arrives, and send `completed` alone
when the harness only reports finished calls. The result event carries no
`args`; the fold takes them from the call. Duration is the harness's own
figure when it gives one, otherwise the time between the two events.

A `tool.call` entry's widget data is a `ToolCallView`, built only by
`toolCallView(payload, show)`:

```ts
{ name, ok, status: "started" | "completed",
  content: "recorded" | "missing" | "withheld",
  callId?, durationMs?, exitCode?,
  intent?, args?, command?, output?, range?, edit? }
```

`content` separates the three cases a client must not confuse: `recorded`
(`output` is what the call printed, even when empty), `missing` (no result was
captured: a call still running, or an event from before pairing with no
output) and `withheld`.

#### Activity on each surface

| Surface | Activity types | Tool calls |
|---|---|---|
| Workstream | `WORKSTREAM_ACTIVITY_TYPES` | full |
| Design | `WORKSTREAM_ACTIVITY_TYPES` (its store holds `agent.thinking`, `tool.call`, `run.progress`) | full |
| PM, breakout | `INTENT_ACTIVITY_TYPES`: `agent.progress`, `tool.call` | `withheld` |
| Head of Product, voice | `INTENT_ACTIVITY_TYPES` | `withheld` |

On an intent surface `toolCallView(payload, "intent")` keeps the tool's name,
status, duration and exit code and drops `intent`, `args`, `command`,
`output`, `range` and `edit`; reasoning and raw `run.progress` rows stay in
the store and out of the transcript. That is the whole rule and the only
place it is written. `intentActivityEntries(row)` projects both row types for
the PM, breakout and Head of Product chats.

`agentStreamRows` (`apps/server/src/domain/agent_stream.rs`) decides what
those chats store for one streamed worker event: the raw event, plus the
`agent.progress` intent line. The Head of Product stores them as they arrive
with the turn id; its `agent.message` is still published only at completion,
after project scope is rechecked. The voice chat forwards drafts as they
arrive (see "Voice chat").

`chatEntriesFromWorkstreamEvents(events, { live })` and
`chatEntriesFromPlanning(events, detail, { breakouts, latestPage, live })` are thin
wrappers. After S1 every surface projects stored chat rows through the same
core. `chatEntriesFromDesign(review)` stays only for design conversations
derived from the review record (and its legacy fallback), which cannot be
backfilled.

Parity is tested: the workstream fixture's expected grouping
(`crates/contracts/data/fixtures/workstream-events.json`) is pinned to the
former workbench's DetailPane functions. The native app has no projector; it
shows the entries the server projected.

### Prompt parts (`crates/contracts/src/prompt_parts.rs`)

The rule, role and tool prompt text moved verbatim from the runtime agent,
keyed by `PromptPartId`: `rules.worktree`, `rules.conflict-fix`, `tool.pr`,
`tool.image`, `role.pm`, `role.breakout`, `role.design`, `role.supervisor`,
`role.voice`, `tool.planning.pm`,
`tool.planning.breakout`, `design.handoff` (rendered from the pinned design)
and `context.file` (reserved, no text yet).

`composePrompt(parts, ctx)` returns `{ system, task, combined }`. Parts select
what is included; the layout is fixed per role so output matches the legacy
prompts byte for byte. The worker (`apps/worker/src/lease.rs`) builds every
run's prompt through the Rust port, `prompt_parts::compose_prompt`, and the
generated `crates/contracts/data/fixtures/prompts.json` pins system, task and
combined output for task, conflict-fix, planning, breakout and design runs in
both languages.

## Backend

- `apps/plugin-host/src/domain/chat/`: `specs.ts` (`HARNESS_SPECS` and `CHAT_SPECS`),
  `harness-resolver.ts` (one `resolveHarness` replacing the three; keeps each
  surface's error wording), `turn-store.ts`, `turn-source.ts`,
  `sources/{workstream,planning,design}.ts`, `engine.ts`,
  `handlers/{workstream,planning,design}.ts` and `create-engine.ts`. See C6 and
  C7 below.
- `GET /api/chat/:surface/:id?before=` returns a `ChatView`; `chat.send`,
  `chat.stop` and `chat.decide` go through `/api/commands`. Old routes stay as
  aliases until C8.
- Worker: see "Worker protocol v2 and the chat runner (C4, C5, built)".

### Turn sources and `chat_turns` (C6, built)

- **`chat_turns`** (`crates/contracts/data/database/schema.sql`): `id, surface, chat_id,
  request_key, status, adapter, model, profile_id, runtime_id, lease_id,
  token, epoch, expires_at, attempt, progress, summary, error, data jsonb,
  created_at, started_at, finished_at`. `surface` is `planning`, `breakout` or
  `design`. Design keeps `stage`, `request` and `notes` in `data`
  (`DESIGN_TURN_COLUMNS` reads them back under their old names). The owner
  columns `conversation_id` and `review_id` carry the cascade from
  `planning_conversations` and `design_reviews`, so deleting a project still
  deletes its turns. `chat_turns_one_active_idx` allows one queued or running
  turn per chat; `unique (surface, chat_id, request_key)` replaces the PM
  request key.
- **`chat_turns_all`** is a view over `chat_turns` and `runs` (as `surface =
  'workstream'`, `chat_id = workstream_id`). The busy count for app updates,
  `GET /api/chat` and the engine's one-active-turn check read it.
- **`turn-store.ts`** is the one implementation of claim (bump the epoch,
  set the lease and a 60 s expiry), fence (runtime, lease id, epoch, running
  and unexpired, else `StaleLeaseError`; a match renews), finish, expiry and
  recovery for stored turns. `PlanningService` and `DesignAgentService` use it
  and keep their feature logic: PM context, transcript, tools, autonomy and
  actions; the design stage machine, gates and artifact validation.
- **`TurnSource`** (`turn-source.ts`): `surface`, `handles`, `claimNext(runtimeId,
  adapters)`, `onHeartbeat`, `onEvent`, `onComplete`, `expire`, `recover`,
  `cancel(turnId)`, `activeForRuntime`, optional `adopt` for a reconnecting
  runtime. `sources/workstream.ts` holds what the hub used to do inline: the
  in-memory lease map, git worktree reset, kickoff task, session resume, one
  run per workstream, `run.stalled` on expiry and on boot. `sources/planning.ts`
  covers `planning` and `breakout`; `sources/design.ts` maps the v2 `output` to
  the design artifact.
- **Dispatch.** `WorkerHub.dispatch` gives each open worker one grant per
  round until every worker is full or every source is empty, and each grant
  comes from `claimFairly`: sources are tried round-robin from a cursor that
  moves past the source that granted. A source with a claimable turn is served
  within `sources.length` grants however long the others' queues are
  (`turn-sources.test.ts` checks the bound for several queue shapes;
  `worker-hub.test.ts` checks that a full workstream queue does not hold back
  PM and design turns, and the reverse, which the old dispatcher failed: it
  always offered PM and design first). A source that throws is skipped for
  that pass.
- **Unchanged behaviour.** One active turn per conversation and per review;
  workstream messages queue while a run is active and interrupt on request;
  boot recovery stalls workstream runs and fails PM and design turns; an
  expired lease stalls a workstream run and fails a PM or design turn; every
  fenced write returns `stale lease epoch for run <id>` to v1 and v2 workers.
- **Hints.** The hub emits `{ kind: "chat", surface, id }` (no `seq`, no
  `event`) when a turn is leased, completes or expires. `/api/stream` forwards
  it without moving the replay cursor. The web client ignores it; native
  refetches the chat.

#### Why runs did not move into `chat_turns`

`runs` is the workstream's turn record and much more: before C6, 45 SQL statements in 8
production files read or write it (24 in `commands.ts`), plus 40 in tests;
`sessions.run_id` and `attachments.run_id` reference it with cascades;
`leases`, `worktrees`, `approvals` and every workstream event carry `run_id`;
and it stores the git fields (`branch`, `base_sha`, `worktree_path`, `mode`)
and statuses (`leased`, `pending_approval`, `stalled`) no other surface has.
Moving it would rewrite the git lifecycle, projections and approvals in a
high-risk step for no behaviour change. A trigger-synced copy would be a second
source of truth for every status write. The view gives every reader one place
to ask "what is this chat's turn" without either. Moving `runs` stays possible
later: the view's column list is the target shape.

#### Migration (`apps/plugin-host/src/db/chat-turns-migration.ts`)

Runs on every boot after the chat store migration.
For each of `planning_turns` and `design_executions` that still exists:

1. Fail any active `chat_turns` row whose chat also has an active legacy turn
   (only possible after a downgrade), so the copy cannot trip the one-active
   index.
2. Upsert rows into `chat_turns` in id-ordered batches of 1000
   (`AUTOPILOT_DB_MIGRATION_BATCH` overrides), each its own statement. A
   killed boot resumes; a re-run overwrites earlier copies.
3. In one transaction: check that every legacy row is in `chat_turns` with the
   same status (else boot fails before anything is renamed), drop foreign keys
   into the legacy table (`planning_actions.turn_id`), drop its one-active
   index, and rename it `<name>_legacy`, or merge into an existing legacy copy
   and drop it after a downgrade. A `chat_turns.moved` marker records the row
   counts.

`planning_actions.turn_id` has no foreign key any more, so an older build
writing `planning_turns` again after a rollback can still record actions.
Drop `planning_turns_legacy` and `design_executions_legacy` one release later,
with `planning_events_legacy`.

### Chat engine (C7, built)

- **`ChatEngine`** (`engine.ts`): `send(ref, input)`, `stop(ref)`,
  `view(ref, { before, limit })` and `decide(ref, input)`. It owns what every
  surface shares:
  - **Idempotency.** `chat_requests (surface, chat_id, request_key)` holds
    `pending` while the first request runs and its result once done. A retry
    returns the stored result with `duplicate: true`; a concurrent retry waits
    for it (up to 10 s); a failed send releases the key; a pending row older
    than two minutes is treated as abandoned. A handler's `existing` hook
    returns a result the surface already stored, so a PM request key used
    before the upgrade still resolves to its turn.
  - **One active turn.** The active turn comes from `chat_turns_all`. A
    surface whose `ComposerSpec.queueWhileRunning` is false refuses with its
    old wording (409); a workstream records the message for the next turn, or
    interrupts it with `interrupt`.
  - **Pending messages: queue and steer** (`chat/pending.ts`). A handler with
    `pendingMessages` (PM and breakout) lets the engine keep messages sent
    during a turn in `chat_pending_messages`. A free chat with nothing waiting
    starts the turn directly; otherwise the message is stored as pending and
    shown in `ChatView.pending`. `queue` (default) waits for the turn;
    `steer` (`mode: "steer"` or `interrupt`) stops the running turn with
    `STEER_REASON` and is delivered next. Delivery is one message per turn,
    steers first then send order, serialised per chat and claimed by a
    conditional status update, with the message's own request key as the
    turn's, so a repeat returns the same turn. A turn that completed or failed
    delivers the next message; a stopped turn, and one paused by its usage
    limit, holds queued messages (a steer still goes) until
    `chat.pending.deliver`. A delivery that fails marks the message `failed`
    with its reason, which stays visible until someone retries, edits or
    removes it, and the next one goes.
    `chat.pending.update` (text, mode) and `chat.pending.remove` work until
    delivery starts. At boot and every ten seconds `resume_pending` delivers
    what waits in a chat where nothing works any more, by the same rule; a
    row that a crash left `delivering` is pending again first. The delivered
    `user.message` carries `delivery: { mode, sentAt }`; the PM objective
    adds `deliveryNote`, and `CHAT_DELIVERY_RULES` tells the PM and breakout
    how to answer a queued message and acknowledge a steer.
    A workstream's pending message is delivered by `message_workstream`, which
    marks the row delivered in the transaction that records the message and
    starts the run. Messages that reach a workstream another way while a run
    works (`run.message`, or one that lost the race with a run's start) are
    owed in `owed_messages`, and the next run merges them
    (`docs/server.md`, "What an ended run leaves"). A workstream whose next
    run a message starts is not archived by itself, and when its work goes on
    in another workstream the messages move there with it.
  - **Spec checks.** Attachments only where `composer.attachments`; a per-turn
    harness only where `harness.allowPerTurnOverride` (a workstream follow-up
    keeps its harness); `interrupt` only where `composer.interrupt`; a decision
    only for a widget in the spec.
  - **Hints and dispatch.** Every send, stop and decide emits
    `{ kind: "chat", surface, id }` and wakes the hub. The legacy
    `planning` and `design` hints still come from the feature code.
  - **View.** `ChatView` with `spec` (`CHAT_SPECS`) and `turn` from
    `chat_turns_all`.
- **Handlers** (`handlers/*.ts`, `ChatHandler`): `assertExists`, `existing?`,
  `enqueue`, `stop`, `decide`, `project`. They delegate:

  | | send | stop | decide |
  |---|---|---|---|
  | workstream | `CommandService.messageWorkstream` (follow-up, queue or interrupt) | `run.cancel` on the active run | `approval` → `approval.resolve` |
  | planning, breakout | `PlanningService.message` | `PlanningService.cancel` + hub cancel | `planning.action` → `applyAction`/`dismiss`; `planning.refinement` → `decideRefinement`; `approval` (a fetch or command the turn asked to run) → `approval.resolve` |
  | design | `CommandService.sendDesignMessageNow` (`sendDesignMessage`) | hub `cancelTurn("design")`: the stage is `cancelled`, the review is not blocked | `design.gate` → `design.gate.decide` (gate from the version's stage, `ids[0]` is the direction); `design.options` (`pick`) → `design.design.pick` |

- **Commands** (`crates/contracts/src`): `chat.send { ref, text,
  attachments?, interrupt?, adapter?, model?, requestKey }`, `chat.stop
  { ref }`, `chat.decide { ref, widget, targetId, decision, ids?, note? }`,
  `chat.harness.select { ref, adapter?, profileId?, model? }`. The choice is
  stored per chat (`chat_harness_choices`), returned as `ChatView.harness` so
  every client shows it, and applied by `engine.send` to a message that names
  no harness, strictly: a choice that cannot run refuses the send. No
  `adapter` returns the chat to its default routing.
- **Aliases until C8.** `workstream.message` and `design.message.send` call
  the engine once it is attached to `CommandService` (`createChatEngine`);
  `POST /api/planning/conversations/:id/messages` and `/stop` call
  `engine.send` and `engine.stop` and keep their response shapes. Without an
  attached engine (unit tests that build `CommandService` alone) the commands
  take their direct path.

### Voice chat (supervisor surface)

The supervisor surface holds two chats, told apart by `chat_turns.chat_id`:
the Head of Product (`SUPERVISOR_ID`) and the voice agent (`VOICE_CHAT_ID`,
`"voice"`). There is no new surface, enum value or constraint; the
one-active-turn index is per `(surface, chat_id)`, so each chat has its own
turn. `SupervisorService` and `SupervisorAgent` take the chat from the
`ChatRef` and the turn row (`SUPERVISOR_CHAT_IDS`, `supervisorRef`). The
client contract is `docs/voice.md`.

- **Routes** (`voice-routes.ts`): `POST /api/voice/messages`
  (`VoiceMessage`: `text`, `requestKey`, `origin?`, `about?`, `view?`) and
  `POST /api/voice/stop` call the engine on the voice chat, so idempotency
  and the one-active-turn refusal (409) are the engine's. A system notice
  is refused while a voice turn is active by that same rule.
  `GET /api/voice/turns` (`VoiceService.turns`) lists how the newest
  messages were routed, from `chat_turns.data` through a fixed set of
  fields, for debugging.
- **Tiers** (`VoiceService.answer`, called from `SupervisorService.enqueue`
  once the engine has checked the request key and the one-active-turn rule).
  Tier 0 (`voice-fast.ts`: `voiceConfirmationReply`) and
  tier 1 (`voiceOptions`, then `chooseVoiceIntentWithJev` in
  `jev-routing.ts`) choose a `VoiceAction`; `VoiceService.perform` carries it
  out through the tool handlers below on a draft turn, and `record` writes
  the turn in one transaction: a `chat_turns` row (inserted as running, so
  the one-active-turn index refuses it beside an active turn, and completed
  in the same transaction), `user.message`, what the handlers added
  (`ui.focus`, `supervisor.delegated`), then `agent.message { final: true,
  via }`. A changing tool is called without a key, so tier 1 only issues the
  confirmation; tier 0 redeems it through `confirm` like the agent's second
  call. When neither tier answers, `answer` returns the turn data for the
  agent's turn (`tier: 2`, `escalated`, `jev`, `hint`, `timings.fast`) and
  `SupervisorAgent.enqueue` queues it, writing `voice.route` (`voiceRoute`
  of that data: why the fast tiers passed) between `user.message` and
  `turn.status`.
- **The app answers first.** The exact commands never reach the server: the
  native app matches what it heard against its own table
  (`apps/native/shared/src/voice/command.rs`: an acknowledgement, what is
  waiting, a view, tab, board, notes, project or setting by name, a ticket by
  its tracker identifier) over a `Scene` the host keeps current
  (`AppWindow::voice_scene`: the view on show, the projects, the tickets, the
  layout's views through `voiceScreens`, and the workstream attention). On a
  match `VoiceService` navigates, feeds the machine a tier 0 reply and sends
  nothing; nothing of it is recorded. Only an unmatched command, a system
  notice and the answer to one are posted. The server therefore keeps no
  command table: its tier 0 is the yes or no to a confirmation, which needs
  the key it issued. `VOICE_SENTENCES`, `VOICE_VIEW_SYNONYMS` and
  `VOICE_FILLER` (contracts, mirrored in Rust) hold the wording and word
  lists both sides use, so the app and Jev's answers say the same sentence.
  Client contract and the phrase table: `docs/voice.md`.
- **Jev** (`jev-routing.ts`). `askJev` is the one transport: the request, the
  time budget, the envelope and the failure codes. `chooseModelWithJev` and
  `chooseVoiceIntentWithJev` are its two callers. `jevVoiceRequest` cuts the
  options to 60 and the request to 32 KiB from the tail and says so
  (`trimmed`). Credentials: the project's key, then the install-wide key
  (`app_settings` `jev:apiKey`, saved by `app.settings.update { jevApiKey }`),
  then `JEV_API_KEY`; voice passes no project.
- **Lease.** A Head of Product lease is unchanged: `role.supervisor`, no
  grants, `tools: null`, no token. A voice lease is
  `leaseChat("supervisor", { voice: true, toolGrants })`: prompt part
  `role.voice` (`VOICE_RULES`), no context file, a token minted like a PM
  turn's (`claimTurn(…, { token })`) and one grant per tool with its
  `usage`, which the worker lists under "Additional tools" and calls with
  `autopilot tool voice.<name> '<json>'`. The objective is `VOICE_OBJECTIVE`
  followed by the context inline as JSON, so the model does not spend a
  call reading a file:
  `{ now, message: { text, origin }, notice?, about?: { target, description }, screen?, views, likely?: { note, candidates }, transcript, portfolio }`.
  `screen` is the message's `view`; `views` is each view's id, title and tab
  ids, for a `view` target; `likely` is what the fast tiers matched.
  The worker needs no change: it writes a context file only when the lease
  names one.
- **Overview.** `SupervisorService.overview` is read once per voice message,
  at enqueue. `VoiceService` keeps it by turn id for 30 seconds, so the
  lease and the turn's `status` calls reuse it; completion checks project
  visibility with the ids alone.
- **Capability.** `capabilities.voiceChat` (with `supervisorChat`). A worker
  without it does not know `role.voice`, so `enqueue` does not count it and
  `claimNext` skips voice turns for it; with no capable runtime the message is
  answered with `supervisorStatusText`, as the Head of Product's is.
- **Events.** `user.message { text, origin }`, `turn.status`,
  `agent.message { text, final, via? }` and `ui.focus { target, reason }`.
  `via { tier, ms }` is on every final voice message; for tier 2 it is added
  when the turn finishes, from the time the fast tiers took plus the turn's
  own, with the `voice.route` facts (`reason`, `confidence?`, `threshold?`).
  A voice turn that failed because its account was refused writes a final
  message with the sentence to speak (`spokenTurnFailure`) before
  `turn.status failed`. Unlike
  the Head of Product, a voice turn forwards each streamed `agent.message` at
  once as `final: false`, carrying the full text of the message in progress
  (the planning chat's rule: every update is kept, the latest stands), so
  speech can start early; completion writes the `final: true` message. The
  projection and the next turn's transcript skip `final: false` rows.
  `ui.focus` is a stream event only, not a transcript entry.
- **`VoiceTarget`** (`crates/contracts/src/voice.rs`, mirrored in
  `crates/contracts/src/voice.rs`): a kind and the ids it needs
  (`VOICE_TARGET_REQUIRED`). `resolveVoiceTarget` (`voice-pending.ts`) checks
  the ids exist and belong together and fills in the parent project. A
  `view` target names a view of the layout and optionally a tab of it; both
  are checked with `voiceScreenProblem` against `voiceScreens(loadWorkspace)`.
  The native host shows it with `show_view` and `tab.show { tab }`
  (`apps/native/engineering/src/host/voice.rs`).
- **Account.** A supervisor-surface turn has no project, so
  `SupervisorAgent` resolves its harness and account from the install's
  harness defaults. A refused credential (`credential rejected:` from the
  worker) marks the account in `finishTurn` and at run completion
  (`noteCredentialOutcome`, `harness_profiles.credential_rejected_at`);
  `configuredAccounts` then lists it last for every surface, and
  `SupervisorAgent` also passes over a marked default account
  (`usableAccount`) and a harness with only marked accounts
  (`withoutRejected`). Rotating the credential or completing a turn on the
  account clears the mark. `claimNext` records the account on the turn
  (`chat_turns.profile_id`), which it did not before. See "The agent's
  account" in `docs/voice.md`.
- **Tools** (`VoiceService`, `POST /api/voice/tools/:key`, public in
  `auth.ts`, authorised by `turnForToken`, the lookup the planning tools
  use, plus "this is a voice turn"). Each reuses the service the app calls:

  | Tool | Input | Through |
  |---|---|---|
  | `status` | `{ projectId?, taskId?, workstreamId?, query? }` | `SupervisorService.overview`, `listProjectTaskViews`, `listWorkstreamViews`; `query` is matched against tracker identifiers and titles (`voiceMatchScore`) and returns candidates |
  | `pending` | `{ projectId? }` | `listVoicePending`: pending approvals, PM proposals and refinement proposals, requested configuration (name only), unresolved attention with its PM report; each with a target and a sentence |
  | `show` | `{ target, reason }` | `resolveVoiceTarget`, then `ui.focus` |
  | `instruct_pm` | `{ projectId, text }` | `SupervisorService.delegate`, shared with the Head of Product's explicit destination; the receipt is a `supervisor.delegated` event on the voice chat |
  | `start_work` | `{ projectId, taskId, repoId?, objective? }` | `CommandService.startProjectTask`: the card moves to In Progress and starts through the board path, so autonomy, the worker cap, the design gate and the tracker claim apply. `projectRepoChoice` (shared with PM delegation) returns the repositories instead of guessing when there are several |
  | `stop_work` | `{ workstreamId \| runId }` | `run.cancel` |
  | `decide` | `{ target, decision, confirmation? }` | `approval.resolve`, or `applyAction` / `dismiss` |

- **Confirmation** (`VoiceService.confirm`), for `start_work`, `stop_work`
  and `decide`. The first call performs nothing, stores
  `{ key, fingerprint, afterSeq, issuedAt, used, tool, input }` (the call
  itself, so a spoken yes can run it without the agent) in the issuing turn's
  `chat_turns.data.confirmations` and returns
  `{ status: "confirm", say, confirmationKey }`. A call with the key runs
  only if the key exists, its fingerprint (tool and exact target) matches,
  it is unused and under five minutes old, it was issued by an earlier turn,
  and the voice chat has a `user.message` after `afterSeq` whose `origin` is
  not `system`. Redeeming locks the issuing turn row and marks the key used
  in the same transaction. Secrets are never taken: a configuration request
  is only named and pointed at.

### Worker protocol v2 and the chat runner (C4, C5, built)

- Versions (`crates/contracts/src/worker_protocol.rs`): v1 leases carry
  `purpose` and worker messages are prefixed by it (`heartbeat`/`event`/
  `complete`, `planning.*`, `design.*`). v2 leases also carry
  `chat: LeaseChat { surface, promptParts, toolGrants: {id,url}[], workspace,
  contextFile?, output?, activity }`, and worker messages are unprefixed with a
  `surface`. `leaseChat(surface, { conflictFix, tools })` builds the block;
  `chatForLease` derives it from `purpose` when it is missing.
- Negotiation: the worker sends `capabilities.protocol: 2` in `hello` (stored
  with the runtime's capabilities) and the hub answers `protocol: 2` in
  `hello.ok`. A worker sends v2 messages only to a hub that said so, so a new
  worker also works against an old control plane. The hub logs each runtime
  that connects on v1.
- The hub always sends `chat` and still sends `purpose`, to every worker,
  instead of choosing fields per socket. A v1 worker reads only the fields it
  knows, the block is a few hundred bytes, and lease building stays one code
  path inside each turn source rather than branching on the receiving socket.
- The hub reads both versions with `readLeaseMessage` and handles every surface
  in `WorkerHub.onLeaseMessage`. The fence is the same for every surface and
  version: a wrong lease id, epoch or runtime, or an expired lease, writes
  nothing and gets `stale lease epoch for run <id>`, which makes any worker
  version abandon that turn. The error also carries the refused message's
  `runId`, `leaseId` and `epoch`; a worker files its turns by lease id and
  abandons only that lease's turn, so a newer lease of the same run (granted
  to it again after an outage) keeps running. Workstream leases are fenced in memory, planning and
  design leases by their turn row (`StaleLeaseError`).
  `worker-hub.test.ts` covers stale epochs, expiry and single holders for each
  surface with v1 and v2 workers, including one of each competing for a turn.
- `apps/worker/src/lease.rs` runs every lease: mkdir for a
  scratch workspace, write `contextFile` and swap in its objective, compose the
  prompt from `promptParts`, run the adapter, read `output` (sent as `output`
  to a v2 hub, `artifact` to a v1 hub) and send `complete`, which the worker
  repeats until the hub answers `complete.ok` for that lease. Nothing in it or
  in the harness crates branches on the surface: `AdapterContext` carries
  `workspace_kind` and `prompt { system, task, combined }`.
- **Workspace transport** (additive, any protocol version). The worker sends
  `capabilities.workspaces: ["shared", "git"]`; absent means `["shared"]`.
  After the install-id probe the hub sets each socket's mode: `shared` when
  the ids match, `git` when they do not and the runtime supports it and the
  API serves `git http-backend`, otherwise none (no leases, as before). The
  mode goes to `claimNext(runtimeId, adapters, { transport })`, and the hub
  marks every lease to a git runtime `workspace.transport: "git"`. A
  workstream lease also gets `git: LeaseGit`, in one of two shapes (below);
  this paragraph describes the `mirror` one, `{ url, repoId, branch, headSha,
  baseRef, pushRef, token }` (a pinned design travels inline as `body` and
  `relativePath`, and a written spec brings the chosen option's HTML with it
  as `mock`). The chat runner then works in the worker's data
  directory: `worktrees/<workstream>/home` from a per-repository bare cache
  for git-worktree turns, `scratch/<surface>/<chat>/<turn>` for scratch
  turns, with tool URLs rebased onto the address it connected to. Before
  `complete` it pushes HEAD to `pushRef` and sends `headSha` (an interrupted
  turn commits its partial work first). `WorkstreamTurnSource.onComplete`
  fences, drops the lease (its token stops working), checks the pushed ref
  equals `headSha` and fast-forwards the branch in the API's worktree before
  `completeRun`; a mismatch fails the run with nothing integrated. A plain
  cancel discards pushed work, a steering interrupt keeps it, matching a
  shared worktree. Covered by `apps/server/tests/parity_git.rs`
  and `apps/worker/src/workspace.rs`.
- **Forge workspaces** (additive; `capabilities.forgeWorkspace: true`).
  `claimNext` also receives `forgeWorkspace` and `fleet` (which modes some
  connected runtime takes), and `decideWorkspaceClaim`
  (`domain/forge-workspace.ts`) decides per candidate: the first claim fixes
  `workstreams.workspace_mode`, to `forge` for a git runtime with the
  capability when the repository's remote is on a registered forge with a
  credential that seals to it, otherwise to `mirror`; later claims skip a
  workstream whose mode the runtime does not take, and a run no connected
  runtime can take records why in `runs.waiting` (the turn's `waiting`). A
  `mirror` claim on an unprepared workstream starts `prepareWorkstream` and
  leaves the run queued. A `forge` lease carries `git: { mode: "forge",
  repoId, branch, baseBranch, expectedHead, forge: { url, access } }`, with no
  endpoint or token, `workspace.path: ""`, no `worktrees` row and the pinned
  design inline only. The worker fetches base and branch from the forge,
  refuses a branch that does not contain `expectedHead`, pushes
  `HEAD:refs/heads/<branch>` with `--force-with-lease` on the fetched head,
  and reports `headSha`, `diffStat`, `changedPaths` and (conflict fix)
  `mergesCleanly` on `complete`. `completeRun` stores `head_sha` and takes the
  diffstat, visual-evidence paths and conflict verdict from that report;
  `openChangeFor`, `integrate` and `reconcileMergedChange` ask the provider
  (`RepoProvider.compare`, the change request's mergeability) instead of the
  mirror. A turn that ends unfinished (failed, cancelled or stopped by a
  worker shutdown) commits what it left as `Interrupted: <title>` and pushes
  it, so the next run starts from it on any computer; a worker that is
  shutting down waits for that push and does not report the run cancelled, so
  it resumes. `cancel` still carries `keepWork` for older workers, which drop a
  cancelled turn's work without it. Covered by `apps/server/src/domain/forge_workspace.rs` and
  `apps/server/tests/parity_forge.rs`.
- The tool shim is table-driven: each verb and alias names one grant and the
  lease's `toolGrants` give its URL. A verb without a grant is refused locally
  ("not available on this run"). The PM, its breakouts and the canvas get every
  planning verb; refine only works a session the breakout holds.

### Single chat store (S1, built)

- `events` has `chat_surface`, `chat_id` and `turn_id` and an index on
  `(chat_surface, chat_id, seq)`. Workstream rows set all three
  (`chat_id = workstream_id`, `turn_id = run_id`). Planning, breakout and
  design rows leave `workstream_id` and `run_id` null, so every existing
  workstream reader (projections, boot rebuild, run lookups, Conductor sync)
  is unchanged.
- `migrateChatStore` (`apps/plugin-host/src/db/chat-store-migration.ts`) runs after
  the schema on every boot:
  - If `planning_events` exists, it is copied into `events` in one
    transaction (surface `breakout` for breakout conversations, otherwise
    `planning`; MCP conversations are `planning`), with explicit seqs after
    the current maximum in legacy order, checked by count, and renamed to
    `planning_events_legacy`. The legacy copy is dropped in a later release.
  - Workstream rows are backfilled in 5000-row primary-key ranges, each its
    own statement, so an interrupted boot resumes. A `schema_markers` row
    makes later boots skip it.
- Planning seqs changed in the move. A client holding a planning `before`
  cursor from before the upgrade gets a wrong page once; the workspace
  reloads detail on the next planning hint.
- Planning stores every `agent.message` and the raw agent stream
  (`CHAT_AGENT_STREAM_TYPES`: `agent.message`, `agent.thinking`, `tool.call`,
  `run.progress`), plus the `agent.progress` intent rows as before. The PM
  detail endpoint and the prompt transcript still read the old view: no raw
  stream and the latest `agent.message` per turn. `planningProjection` shows
  the latest `agent.message` per turn too, with the turn's `agent.progress`
  and `tool.call` rows folded into intent-only activity (see "Activity on
  each surface").
- Design stores the same agent stream types with `chat_id = review id` and
  `turn_id = execution id`. Old reviews stay derived.
- EventStore: `appendChat(ref, turnId, type, payload, { db? })`,
  `publishChat(rows)` after a caller's transaction commits,
  `readChat(ref, { before?, after?, limit })`, and `replaySince(cursor)`.
- `/api/stream` replays and streams workstream rows as `kind: "event"` and
  every other chat as `kind: "chat"` (`{ seq, surface, id, event }`, SSE id =
  seq). Consumers of `kind: "event"` (web `eventLog`, native `stream.rs`)
  never see another surface, so neither needed a change. The `planning` and
  `design` refresh hints are unchanged.
- `GET /api/chat/:surface/:id?before=&limit=` returns `{ ref, turn, entries,
  hasOlder }`, and since C7 also `spec`.
- PM, breakout and design turns moved to `chat_turns` in C6.

## Client

The TypeScript workbench was removed. The native app is the only chat client;
the section below describes its implementation.

## Native (`apps/native`)

- `autopilot-shared` (no GPUI): `chat.rs` serde mirrors of the contract;
  `api.rs` `runtimes()`, `harnesses()`, `chat_view()`; `Snapshot.runtimes`;
  `stream.rs` parses planning, design and chat kinds (today `Other`, :21);
  `present.rs` `sidebar_groups()` ported from the former workbench
  `Sidebar.tsx` (:137-175, labels :15-23) with parity tests for the same
  grouping; `project_filter()`.
- `autopilot-ui` (new, GPUI): button, pill, tag, mono, status dot,
  collapsible, list (uniform_list with selection and j/k), panel, tabs,
  segmented, banner, empty note, keycap, text input (from
  `engineering/src/input.rs`), markdown (from `md.rs`), theme helpers, and an
  `examples/gallery.rs`. Moved from `plugins/engineering/src/view.rs:1645-1762`.
- `autopilot-chat` (new, GPUI): `ChatView` entity, timeline, composer,
  `WidgetRegistry` and built-in widgets (prompt, answer, activity, line,
  approval, run status, diff summary, and the agent's stream: tool call,
  progress, file changed, commit, test), from `view.rs:1332-1370`,
  `:1478-1534`, `:1764-1846`, `:1196`.

  ```rust
  pub trait ChatSource: 'static {
      fn view(&self) -> &ChatViewModel;
      fn composer(&self) -> ComposerSpec;
      fn send(&mut self, text: String, mode: SendMode, cx: &mut App) -> Task<Result<Note, String>>;
      fn stop(&mut self, cx: &mut App) -> Option<Task<Result<(), String>>>;
      fn decide(&mut self, target: &str, decision: &str, cx: &mut App) -> Task<Result<Note, String>>;
      fn load_older(&mut self, cx: &mut App);
  }
  pub trait ChatWidget {
      fn kind(&self) -> &'static str;
      fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, window: &mut Window, cx: &mut App) -> AnyElement;
  }
  ```
- Every surface's chat is an `ApiChatSource` over `/api/chat/:surface/:id`
  with a `ChatBackend` for its writes and pinned items: `WorkstreamBackend`
  (`plugins/engineering/src/backend.rs`), `PlanningBackend`, `DesignBackend`
  and the supervisor's.
- `engineering` (later the app): TopBar (project picker from web
  `ProjectTabs.tsx:12`; views from `App.tsx:249-282`), StatusBar (from
  `App.tsx:352-375`), Sidebar (status groups, runtimes, harnesses from
  `Sidebar.tsx:426-460`).

## Migration waves

Every step ships alone and passes `pnpm typecheck && pnpm test` (native:
`pnpm native:test && pnpm native:clippy`).

| Wave | Steps |
|---|---|
| 1 (parallel) | **C1** contract + projectors + contracts test script. **C2** prompt parts + `composePrompt`, golden byte-identical worker prompts, dead `buildPrompt` removed. **C3** one harness resolver (must merge before C6). **W1** timeline primitives + `useStickyScroll` out of DetailPane, no behaviour change. **N1** `autopilot-ui` crate. |
| S1 (after C1 and C3, before C6) | Single chat store migration, `appendChat`/`readChat`, planning/design writers, SSE filtering. High risk. |
| 2 | **C4** worker protocol v2 (high risk: mixed-version remote workers, lease fencing). **C5** chat-runner (after C2, C4; fixes the duplicate role rules). **W2** `ChatComposer` + `HarnessModelChoice` in all three surfaces. **N2** UI primitives + gallery. **N3** shared runtimes, harnesses, sidebar groups, stream kinds. |
| 3 | **C6** `TurnSource` + sources, `chat_turns` (high risk). **W3** widget registry, cards moved. **N4** `autopilot-chat`, consumed by engineering. |
| 4 | **C7** `/api/chat`, `chat.*` commands, engine. **W4** `<Chat>` + `useWorkstreamChat` in DetailPane (high risk, hot path). **N5** native shell. |
| 5 | **W5** PlanningWorkspace → `<Chat>`. **W6** DesignReview → `<Chat>`. |
| 6 | **N6** native planning and design chat via `/api/chat`. |
| 7 | **C8** remove legacy routes and aliases. |

## Open decisions

- Whether `runs` moves into `chat_turns`, and when. Today the view is enough;
  see "Why runs did not move into `chat_turns`".

- Where the global harness order lives in settings, and how a project policy
  narrows it.
- When `purpose` and the v1 message prefixes are removed. Proposed: one
  release after every enrolled runtime reports `capabilities.protocol >= 2`;
  C8 is the latest point.
- What `context.file` should say once planning context is passed as a prompt
  part rather than a scratch-directory file.
