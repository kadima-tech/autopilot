# Voice mode: server contract

Voice mode lets the user talk to Autopilot. The client hears the wake word
and transcribes the command locally. It then **answers the command itself
whenever it can** from what it already holds: the exact commands that open
something, name a ticket or ask what is waiting (see "What the client answers
itself"). Nothing is sent for those, and the server keeps no record of them.

Only what the client cannot answer is sent here, as **text**. The server
answers it from the fastest of three tiers (see "Tiers"): without a model
(a yes or no to a confirmation), through one Jev decision, or through a voice
agent (an LLM a worker runs through a harness, like the Head of Product) that
decides what to do with tools. The client speaks the reply. No audio reaches
the server.

This page is for client authors. The design is in
`docs/architecture/04-chat-module.md` ("Voice chat").

## The conversation

The voice conversation is the chat `{ surface: "supervisor", id: "voice" }`
(`VOICE_CHAT_ID`). It sits beside the Head of Product chat
(`id: "head-of-product"`), with its own transcript and its own active turn.

- Read: `GET /api/chat/supervisor/voice` (a `ChatView`).
- Live: `GET /api/stream` carries `{ kind: "chat", seq, surface: "supervisor", id: "voice", event }`.

## Routes

All but the tool route take the operator, like every other `/api` route.

### `POST /api/voice/messages`

```ts
{ text: string, requestKey: string, origin?: "user" | "system", about?: VoiceTarget, view?: VoiceView }
```

- `origin` defaults to `"user"`: a transcribed command.
- `origin: "system"` is a notice the app raises itself ("A tool approval is
  waiting on workstream X"), with `about` naming the item. The agent is told
  it is a notice, gets the item's description, calls `show` on it and asks the
  user one short question. A notice is never treated as the user's answer to a
  confirmation.
- `about` is validated (see `VoiceTarget`); an unknown id is `404`, a
  malformed target `400`. It may also accompany a user message, as context for
  what the user is looking at.
- `view` is what the app is showing, so "the board" and "this ticket" have
  something to refer to:
  `{ screen, projectId?, workstreamId?, taskId?, tab?, conversationId? }`.
  `screen` is the view's layout id (`engineering`, `planning`, `design`,
  `projects`); the rest is whatever that view has open. Optional: a body
  without it is valid, and the server then never assumes a current project.
- `requestKey` makes a retry safe: the same key returns the first result with
  `duplicate: true`.

The response has the shape `POST /api/supervisor/messages` returns: `200` with
`{ turnId }`, or `{}` when the message needed the agent and no runtime can run
the voice role, in which case the chat already holds the deterministic
portfolio status text as the `agent.message` to speak. A fast answer returns
`{ turnId }` too; its turn is already complete and its events are already on
the stream when the response arrives.

Refusals: `400` invalid body, `404` unknown `about`, **`409` while a voice
turn is queued or running**. The 409 is how system notices are kept from
interrupting: raise the notice again once the turn has ended. To interrupt on
the user's behalf, call stop first, then send.

### `POST /api/voice/stop`

Stops the active voice turn. `{ stopped: true, turnId }` or `{ stopped: false }`.

### `GET /api/voice/turns?limit=20`

For working out why a command was handled the way it was: the newest voice
turns, newest first (`limit` 1 to 100, default 20).

```ts
{ turns: Array<{
    id, text, origin: "user" | "system",
    status: "queued" | "running" | "completed" | "failed" | "cancelled", error: string | null,
    tier: 0 | 1 | 2 | null, intent: string | null, confidence: number | null,
    jev: { ms, offered, trimmed, choice?, confidence?, code?, threshold? } | null,
    escalated: string | null,
    route: { reason, confidence?, threshold? } | null,   // tier 2 only: what `via` carries
    timings: { total?, jev?, fast?, agent? } | null,
    agent: { adapter, model, profileId } | null,          // tier 2 only: what the turn ran on
    createdAt, finishedAt,
}> }
```

Only these fields leave the turn's data: no confirmation key, tool token or
Jev key is in the answer. `tier` and the rest are null on a turn recorded
before they were kept.

### `POST /api/voice/tools/:key`

The agent's tool endpoint; a client never calls it. It is outside operator
authentication and authorised only by the bearer token of a running,
unexpired voice turn.

## What the client answers itself

The native app tries every command it hears against its own table first
(`apps/native/shared/src/voice/command.rs`), using the projects, tickets,
layout and workstream attention it already holds. A match is carried out at
once: the app navigates, speaks, and sends nothing. Only when the table does
not name exactly one thing does the text go to the server. A system notice,
and the user's answer to one, always go to the server.

The text is matched lower-cased, without punctuation or filler (`please`,
`okay`, `hey autopilot`, `thanks`; `VOICE_FILLER`), as the whole utterance.
"Go" is any of open, open up, show, show me, go to, navigate to, take me to,
jump to, bring up, pull up, switch to, display, optionally after "can you" or
"could you".

| Said | Does |
|---|---|
| what needs me · what needs my attention · what's waiting (for me, on me) · what do I need to do | Says how many things wait and the newest three; shows `needs-you` |
| *Go* the board | The board of the project on screen, else of the only project |
| *Go* the board of/for/in *project* · *Go* the *project* board | That project's board |
| *Go* settings · *Go* preferences | `settings` |
| *Go* voice settings | `settings-section` `voice` |
| *Go* the head of product | `head-of-product` |
| *Go* my notes | The notes of the project on screen, else of the only project |
| *Go* project *name* · *Go* the *name* project | That project, when the name is exactly one project's |
| *Go* (the) *view* (page, panel, view, tab, screen, section, window) | That view: `view` `{ screen }`. Settings opens as `settings` |
| *Go* (the) *tab* (tab) · *Go* *view* *tab* · *Go* (the) *tab* in/on/of (the) *view* | That tab: `view` `{ screen, tab }`. A Settings section opens as `settings-section` |
| *Go* *reference* · (what is) the status of *reference* · how is *reference* | Shows the ticket and says its status, when the words name exactly one ticket by its tracker identifier ("COR 4262") |

The rows are tried in this order, so "the board" and "my notes" still mean
the project's when there is a current project, and the Planning view's tab
otherwise.

**What is waiting** is the attention on the workstreams the app holds:
blocked, failed and undecided work, and the approvals a workstream waits for.
The app does not hold the PM's proposed decisions, note refinements or
requested settings, so those are not counted here; the server's
`voice.pending` tool and Jev's "say what is waiting" option still list them.
Before the first snapshot has arrived the app does not answer and the command
is sent.

**Views and tabs** are named as the layout in effect names them (a view's
title, and the titles of the tabs in its plugin's slots), so a renamed or
removed view changes what can be said. A view also answers to a few spoken
names: Engineering to "work" and "workstreams"; Planning to "plan", "PM" and
"project manager"; Design to "designs"; Projects to "project list" and
"portfolio" (`VOICE_VIEW_SYNONYMS`). A view outranks a tab of the same name
("design" is the Design view, not a project's Design tab). A tab title that
several views have ("memory", "conversation", "activity") means the tab of
the view on screen; from any other view it is not guessed. An "&" in a title
is said as "and" or left out.

**Acknowledgements.** An utterance that is only acknowledgement or filler
ends the exchange and starts nothing: any of yeah, yep, yup, yes, gotcha, got
it, cool, right, alright, all right, sure, fine, good, great, nice, perfect,
understood, I see, makes sense, sounds good, no problem, mhm, mm, hmm, never
mind, alone or strung together ("Yeah, gotcha"), or nothing but filler
("Okay, thanks"). Anything more is a command ("yeah, open the board"). The
app says nothing and returns to the wake phrase. When the last reply asked
something (it contains a question mark) the same words are an answer, and are
sent.

What the app says is worded from `VOICE_SENTENCES` in the contracts, which
the server's own replies use too ("Showing the board of Atlas.", "Opening
Board in Planning.", "5 things are waiting on you. … And 2 more.").

## Tiers

A user message that reaches the server is tried against each tier in order. A
system notice always goes to tier 2.

| Tier | Answers | Model | Typical cost |
|---|---|---|---|
| 0 | A bare "yes" or "no" to the confirmation the last voice turn asked for | none | a few database reads |
| 1 | One of the actions offered for this message: show an item or a screen, say what is waiting, say an item's status, send the words to a project's PM, or ask to start, stop, approve or reject | one Jev decision, bounded at 2.5 s | one HTTP call |
| 2 | Everything else: open questions, longer answers, anything tier 1 is unsure of | the voice agent on a worker | seconds to a minute |

A command from the client's own table that is sent anyway (an older client,
or one the app could not resolve) is a message like any other: Jev's options
include every view, the board, the notes and what is waiting.

**Yes and no.** `yes`, `yeah`, `yep`, `do it`, `go ahead`, `confirm`,
`approve`, `sure` confirm; `no`, `nope`, `don't`, `do not`, `cancel that`,
`stop`, `never mind` decline. Only as the whole utterance: "yes please open
the board" is a command. They answer a confirmation only when the newest
voice turn asked for it, so anything said in between withdraws the question.
A "no" uses the key up and the reply says nothing was done.

**Tier 1** needs a Jev key (see "The Jev key"). The server builds the options
from the current state, each with a short sentence Jev reads, and acts only
when Jev's confidence is at least `JEV_VOICE_MIN_CONFIDENCE` (default `0.6`).
Every view of the main window is always among them and leads the list
(`show:view:<screen>`, "Open the Engineering view (also called work,
workstreams): workstreams, their activity, changes and memory."), so a loose
or mis-heard phrase ("show me the sign") still has the view to land on and
the cut to Jev's 60 options never drops one. The tabs of the view on screen
follow (`show:view:<screen>:<tab>`); the other views' tabs close the list.
A navigation or an answer runs at once. An action that changes something is
only asked about: the reply is the confirmation question, and the user's
"yes" then runs it through tier 0. An instruction for a PM is the user's own
words, sent without confirmation as the `instruct_pm` tool does. No key, a
Jev failure or timeout, a low confidence and Jev choosing "escalate" all go
to tier 2.

Every reply says which tier produced it (`via`, below), and the turn's
`chat_turns.data` records `tier`, `intent` (the rule or the option chosen),
`confidence` and `jev { ms, offered, trimmed, choice | code, threshold? }`
when Jev was asked, `escalated` (why tiers 0 and 1 passed: `system_notice`,
`no_key`, `jev_failed`, `escalate`, `low_confidence`) and `timings` in
milliseconds (`total`, `jev`, and for tier 2 `fast` and `agent`). A tier 2
turn also says why on the wire (`voice.route` and `via.reason`, below), and
`GET /api/voice/turns` lists all of it.

## Events on the voice chat

| Event | Payload | Meaning |
|---|---|---|
| `user.message` | `{ text, origin }` | The message as sent. `origin` is `"user"` or `"system"`. |
| `turn.status` | `{ status, error?, waiting? }` | `queued`, `running`, `completed`, `failed`, `cancelled`. |
| `agent.message` | `{ text, final, via? }` | The reply. See below. |
| `ui.focus` | `{ target: VoiceTarget, reason }` | Navigate to `target` and highlight it. |
| `voice.route` | `{ tier: 2, reason, confidence?, threshold? }` | The message went to the agent, and why. Written with the message, before `turn.status` `queued`. |
| `agent.progress`, `tool.call`, … | | The agent's activity, as on the Head of Product chat. |

Payloads other than `ui.focus` also carry `projectIds`, the server's
visibility scope; ignore it, and ignore event types not listed here
(`supervisor.receipt`, `supervisor.delegated`).

### Partial text

While the agent streams, each update is an `agent.message` with
`final: false` whose `text` is **the full text of the message in progress**,
not a delta: replace what you have. This is how the planning chat streams.
An agent may write a few words, call a tool and start again, so a later draft
does not have to extend an earlier one; a speech queue should only commit to
sentences that survive into the next draft, or simply start on the first
complete sentence and correct course on `final`.

The turn ends with one `agent.message` with `final: true`: the text to speak,
and the only one kept in the transcript (`GET /api/chat/supervisor/voice`
never shows a draft). It is followed by `turn.status` `completed`. A stopped
turn has no final message, and neither has a failed one, with one exception:
when the agent's account was refused, the failed turn first writes a final
message with the sentence to speak ("I could not reach the agent: the Claude
sign-in was refused. Rotate it in Settings.") and then `turn.status`
`failed`. Without a final message, say nothing, or the `error`.

A final message with empty `text` has nothing to say: speak nothing and end
the exchange (the native app returns to the wake phrase without opening a
follow-up window, and leaves "Last reply" as it was).

A final message of the voice chat carries `via: { tier: 0 | 1 | 2, ms }`: the
tier that answered and the time from the message arriving to the reply. The
native popover shows it as "Answered in 0.4 s · instant" (tier 0, and every
command the app answered itself), "· Jev" (tier 1) or "· agent" (tier 2). The
status fallback has no `via`.

**Why the agent.** A tier 2 turn says why the fast tiers passed, twice: in
the `voice.route` event written with the message, so the app can show it
while the agent works, and in the final message's `via`, which adds the same
fields: `via: { tier: 2, ms, reason, confidence?, threshold? }`.

| `reason` | Meaning | Popover |
|---|---|---|
| `no_key` | No Jev key, so tier 1 was skipped | (no Jev key is set) |
| `jev_failed:<code>` | Jev did not give a usable answer; `code` is `timeout`, `unreachable`, `invalid_key`, `rate_limited`, `http_error`, `invalid_response` or `unsupported` | (Jev could not be reached: timeout) · (Jev failed: invalid key) |
| `jev_escalated` | Jev chose "escalate": the command needs reasoning, or no option fits | (Jev found no fast answer) |
| `low_confidence` | Jev chose an option below the threshold; `confidence` (null when Jev gave none) and `threshold` say how far | (Jev was not confident: 0.42) |
| `system_notice` | A notice the app raised, which always goes to the agent | (a notice from the app) |
| `no_fast_match` | The turn records no reason | (no fast answer fits) |

The native popover puts it after the state sentence while the agent works
("Thinking… (Jev was not confident: 0.42)") and after the answer line once it
has replied ("Answered in 14.0 s · agent (Jev was not confident: 0.42)"). A
client ignores a reason it does not know.

A tier 0 or 1 answer is three kinds of event written together, in this order
and with no `turn.status`: `user.message`, any `ui.focus` (or
`supervisor.delegated`), then the final `agent.message`. There are no drafts.

Replies are written for speech: short plain sentences, no markdown, no ids.

## `VoiceTarget`

```ts
{ kind: "project" | "board" | "task" | "workstream" | "decision" | "approval" | "design" | "settings" | "needs-you"
        | "notes" | "head-of-product" | "settings-section" | "view",
  projectId?, taskId?, workstreamId?, conversationId?, actionId?, approvalId?, section?, screen?, tab? }
```

| Kind | Required from a client | In `ui.focus` |
|---|---|---|
| `project`, `board` | `projectId` | `projectId` |
| `task`, `design` | `projectId`, `taskId` | the same |
| `workstream` | `workstreamId` | plus `projectId` |
| `decision` | `projectId`, `conversationId`, `actionId` | the same |
| `approval` | `workstreamId`, `approvalId` | plus `projectId` |
| `settings` | none | `projectId` when it is one project's settings |
| `needs-you` | none | none |
| `notes` | `projectId` | `projectId` |
| `head-of-product` | none | none |
| `settings-section` | `section` (the section's layout id, such as `voice`) | `section` |
| `view` | `screen` (a view's layout id: `engineering`, `design`, `planning`, `projects`, `settings`) | `screen`, `tab` when a tab of it is meant (its contribution id: `board`, `notes`), `projectId` when the project to show it for is known |

A `view` is one of the app's views rather than an item in one. `screen` and
`tab` are checked against the layout in effect (`voiceScreens`, from the
workspace `GET /api/workspace` serves): a view the layout does not have, or a
tab that view does not have, is `404`. The app shows the view (Settings in
its own window) and, with a `tab`, sends it `tab.show { tab }`; a Projects
tab is shown only while a project is open.

A client that meets a kind it does not know stays where it is.

The schema is `VoiceTargetSchema` (`packages/contracts/src/voice.ts`, Rust
`autopilot_contracts::voice::VoiceTarget`). The server checks that the ids
exist and belong together and fills in the parent project before emitting, so
a `ui.focus` target is always complete.

## What the agent can do

| Tool | Does | Confirmation |
|---|---|---|
| `status` | Portfolio, a project's tickets and workstreams, or a spoken reference resolved to candidates | no |
| `pending` | Everything waiting on the user | no |
| `show` | Emits `ui.focus` | no |
| `instruct_pm` | Queues an instruction for one project's PM | no |
| `start_work` | Starts a ticket through the board's start path | yes |
| `stop_work` | Cancels a workstream's active run | yes |
| `decide` | Approves or rejects a pending approval or PM proposal | yes |

Confirmation is enforced by the server, not left to the model. The first call
does nothing and returns a question; the agent says it and its turn ends. The
action runs only on a second call in a **later** turn, after a `user.message`
whose `origin` is not `"system"`. So a client must send the user's "yes" as an
ordinary user message; there is no separate confirm route. A key lasts five
minutes, works once and only for the exact action it was issued for.

The same gate serves all three tiers. A question asked by tier 1 or by the
agent is answered by tier 0 when the user says a bare yes or no; any other
answer ("yes, the second one") reaches the agent, which makes the second call
itself.

## The Jev key

Voice spans projects, so tier 1 uses a key for the whole install: the one
saved in **Settings → Harness defaults → Jev routing key**, else the control plane's
`JEV_API_KEY`. It is saved with `app.settings.update { jevApiKey }` (null or
empty revokes it), stored on the control plane and never returned;
`GET /api/settings` reports `jev: { configured, source: "install" |
"environment" | null }`. A project without its own Jev key uses the same key
for model routing, which is why it is set with the defaults every project
inherits; Settings → Voice only says whether fast answers have a key and
links there. Without a key tier 1 is skipped and nothing is said about
it. The key never appears in a turn, an event or an error.

Configuration values and secrets are never taken by voice: the agent sends a
`ui.focus` to `settings` and asks the user to enter the value there.

## The agent's account

A tier 2 turn (and a Head of Product turn, which shares the code) is not in
a project, so its harness and account come from the install: the harness
from **Settings → Harness defaults** (the default harness, else the fallback
order), and the account from the default account set there for that harness,
else the harness's first account.

An account whose credential the harness refused is passed over. When a turn
fails with the worker's `credential rejected: …`, the account it ran on is
marked (`harness_profiles.credential_rejected_at`); this holds for every
kind of turn and run, not only voice. A marked account sorts last among its
harness's accounts, so it is no longer "the first account" for anything that
has no account chosen. A voice or Head of Product turn goes further: it
skips a marked account even when it is the install's default, and skips a
harness whose every account is marked while another harness can run the
turn. With nothing better it tries the marked account again. The mark is
cleared when the credential is rotated in Settings → Accounts or a turn
completes on the account. Until then the account's row in Settings →
Accounts says the harness refused its credential; the account stays
`ready`, so a refusal that was a passing fault disables nothing. The failed turn itself speaks a sentence saying
what to do (see "Partial text").

A project's own account for a harness is the user's choice and is never
swapped out: a PM, design or workstream turn on a marked, chosen account
fails with the same message until the credential is rotated.

## Availability

A tier 2 turn goes only to a runtime that advertises both
`capabilities.supervisorChat` and `capabilities.voiceChat`. Without one,
tiers 0 and 1 still answer, and a message that needed the agent still
succeeds with the status fallback above.
