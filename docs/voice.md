# Voice mode: server contract

Voice mode lets the user talk to Autopilot. The client hears the wake word,
transcribes the command locally and sends the **text** here; a voice agent (an
LLM a worker runs through a harness, like the Head of Product) decides what to
do with tools, and the client speaks its reply. No audio reaches the server.

This page is for client authors. The design is in
`docs/architecture/04-chat-module.md` ("Voice chat").

## The conversation

The voice conversation is the chat `{ surface: "supervisor", id: "voice" }`
(`VOICE_CHAT_ID`). It sits beside the Head of Product chat
(`id: "head-of-product"`), with its own transcript and its own active turn.

- Read: `GET /api/chat/supervisor/voice` (a `ChatView`).
- Live: `GET /api/stream` carries `{ kind: "chat", seq, surface: "supervisor", id: "voice", event }`.

## Routes

All three take the operator, like every other `/api` route.

### `POST /api/voice/messages`

```ts
{ text: string, requestKey: string, origin?: "user" | "system", about?: VoiceTarget }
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
- `requestKey` makes a retry safe: the same key returns the first result with
  `duplicate: true`.

The response has the shape `POST /api/supervisor/messages` returns: `200` with
`{ turnId }` when a turn was queued, or `{}` when no runtime can run the voice
role, in which case the chat already holds the deterministic portfolio status
text as the `agent.message` to speak.

Refusals: `400` invalid body, `404` unknown `about`, **`409` while a voice
turn is queued or running**. The 409 is how system notices are kept from
interrupting: raise the notice again once the turn has ended. To interrupt on
the user's behalf, call stop first, then send.

### `POST /api/voice/stop`

Stops the active voice turn. `{ stopped: true, turnId }` or `{ stopped: false }`.

### `POST /api/voice/tools/:key`

The agent's tool endpoint; a client never calls it. It is outside operator
authentication and authorised only by the bearer token of a running,
unexpired voice turn.

## Events on the voice chat

| Event | Payload | Meaning |
|---|---|---|
| `user.message` | `{ text, origin }` | The message as sent. `origin` is `"user"` or `"system"`. |
| `turn.status` | `{ status, error?, waiting? }` | `queued`, `running`, `completed`, `failed`, `cancelled`. |
| `agent.message` | `{ text, final }` | The reply. See below. |
| `ui.focus` | `{ target: VoiceTarget, reason }` | Navigate to `target` and highlight it. |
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
never shows a draft). It is followed by `turn.status` `completed`. A failed or
stopped turn has no final message; say nothing, or the `error`.

Replies are written for speech: short plain sentences, no markdown, no ids.

## `VoiceTarget`

```ts
{ kind: "project" | "board" | "task" | "workstream" | "decision" | "approval" | "design" | "settings" | "needs-you",
  projectId?, taskId?, workstreamId?, conversationId?, actionId?, approvalId? }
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

Configuration values and secrets are never taken by voice: the agent sends a
`ui.focus` to `settings` and asks the user to enter the value there.

## Availability

A voice turn goes only to a runtime that advertises both
`capabilities.supervisorChat` and `capabilities.voiceChat`. Without one,
messages still succeed and are answered with the status fallback above.
