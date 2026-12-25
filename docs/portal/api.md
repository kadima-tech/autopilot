# Using the API

The control plane is one HTTP API on one port (`PORT`, default 3001). The
native app, the worker, MCP clients and agent runs all use it. There is no
separate public API: what the native app can do, a script can do, through the
same routes and the same commands.

- **Reads** are `GET` routes returning JSON, plus one server-sent event stream
  that tells a client what changed.
- **Writes** are mostly *commands*: `POST /api/commands` with a type and a
  payload, validated by the contracts. A few areas (settings, routing, the
  tool library, MCP clients) also have their own `PUT`/`POST`/`DELETE` routes.

Every route, with its parameters, request body and every response, is in the
[API reference](../api/openapi.yaml), also downloadable as
[openapi.json](reference/openapi.json) (OpenAPI 3.1). The payload of every
command is in [Commands](reference/commands.md). Both are held to the code:
the route list and the command schemas are read from it, and contract tests
check that the running API answers exactly as documented.

## Authentication

On a laptop the API binds to `127.0.0.1` and asks for nothing. It requires a
token only when `AUTOPILOT_API_TOKEN` is set, and refuses to bind to any other
address without one (`assert_safe_bind` in `apps/server/src/auth.rs`).

| Caller | Credential | Where it is checked |
| --- | --- | --- |
| A person, a script, the native app | The operator token as `Authorization: Bearer <token>`, or the `autopilot_session` cookie that `POST /api/auth/login` sets from it | Every route marked *Operator* in the route reference |
| An agent run or chat turn | Its own lease token, given to the run with its tool URLs | The `/api/agent/tools/*`, planning and voice tool routes, `POST /api/broker/mint`, git's `/api/git/*`, and the package of a run that moves (`/api/worker/handoffs/*`) |
| An external MCP client | Its client token (`apmcp_…`), minted once and stored only as a hash | `POST /api/mcp` |
| A worker | In its `hello`: the enrollment secret (`AUTOPILOT_WORKER_TOKEN`) when auth is on, else the runtime token it was given | The `/api/worker` WebSocket |
| A forge webhook | A signature over the body | `POST /api/hooks/ci` |

Which routes skip the operator token is one function, `is_public_route` in
`apps/server/src/auth.rs`. The API reference reads it, so the credential it
shows for each route is always the code's answer. A refused request is
`401 {"ok":false,"error":"authentication required"}`.

## Reading state

Start with `GET /api/snapshot` (projects, workstreams, runtimes and the rest of
what the app shows at launch) or a narrower read such as `GET /api/projects`:

```sh
curl -s http://127.0.0.1:3001/api/projects
# {"projects":[{"id":"proj_notes","name":"Notes API","slug":"notes-api",…}]}
```

Then hold `GET /api/stream` open to follow changes:

```sh
curl -sN "http://127.0.0.1:3001/api/stream?cursor=0"
```

The stream is resumable. Stored events carry their sequence number as the SSE
`id`; reconnect with `?cursor=<last id>` (or the standard `Last-Event-ID`
header) and everything after it is replayed before live messages resume, so a
dropped connection costs only latency. After the replay the stream sends one
`{"kind":"snapshot","snapshot":{…}}` message with the current state, and a
`: ping` comment every 20 seconds keeps proxies from closing it. Every other
message is a hint that tells the client which view to re-read:

<!-- generated:stream-messages -->
| `kind` | Fields | Meaning |
| --- | --- | --- |
| `event` | `seq`, `event` | A stored workstream row. |
| `chat` | `seq`, `surface`, `id`, `event` | A stored row from a chat other than a workstream. It travels as its own kind so every consumer of `kind: "event"` keeps seeing workstream rows only. |
| `chat` | `surface`, `id` | A chat's turn or cards changed without a stored row; clients refetch its view. |
| `workstream` | `workstream` | A workstream's view changed; `workstream` is the new view. |
| `planning` | `projectId`, `conversationId` |  |
| `design` | — |  |
| `board` | — |  |
| `notes` | `projectId` |  |
| `note-capture` | `capture` | A note capture changed; `capture` is its view. |
| `note-captures` | — |  |
| `projects` | — |  |
| `runtime` | — |  |
| `workspace` | — |  |
| `canvas` | `projectId` |  |
| `pending` | `projectId` | What waits on the user in this project changed, or what they handled; clients refetch `GET /api/pending`, `GET /api/pending/handled` and the project's view, whose `activity` can say what waits. |
| `activity` | `projectId` | What the project manager is doing may have changed; clients refetch the project's view. |
| `ready` | — |  |
<!-- /generated:stream-messages -->

## Writing with commands

A command is a type and a payload. The payload is parsed by that type's
contract in `crates/contracts/src/commands.rs`, so a field with a default may
be left out:

```sh
curl -s -X POST http://127.0.0.1:3001/api/commands \
  -H 'content-type: application/json' \
  -H 'x-idempotency-key: note-2026-11-27-export' \
  -d '{"type":"projectNote.create","payload":{"projectId":"proj_notes","body":"Try the export button"}}'
# {"ok":true,"result":{"noteId":"pnote_…","projectId":"proj_notes","note":{…}}}
```

- A success is `200 {"ok":true,"result":…}`. A refusal, including a payload
  that fails validation, is `400 {"ok":false,"error":"<a readable reason>"}`.
- With an `x-idempotency-key`, a successful answer is stored in `command_log`
  and a retry with the same key gets the stored answer instead of running the
  command again. Refusals are not stored, so a corrected retry can reuse the
  key.
- A command that changes what clients show also publishes the matching hint
  on the stream; you do not need to poll.

The Rust server runs every command type; idempotency keys are kept in
`command_log`.

## Contracts

Request and response shapes come from the contracts:

- `crates/contracts` (Rust, `autopilot-contracts`) is the source. Its
  schemas validate commands and inputs with zod's messages, held to recorded
  verdicts by the frozen fixtures in `crates/contracts/data/fixtures`. These
  reference pages are generated from its types and their doc comments.

A Rust client or tool should depend on `autopilot-contracts` rather than copy a
type; the native app does.

## Adding or changing a route

Routes live in the Rust server (`apps/server`). How the parity recordings
hold a route's answers, and how to re-record them after a deliberate change,
is in [The Rust control plane](../server.md#changing-a-route). For the docs:

1. Document the route in its area's file in `docs/api` (`docs/api/projects.yaml`
   for a project route): a summary, its parameters, its request body (a `$ref`
   to the zod schema it validates with, when it has one) and every response it
   can send, with an example.
2. Exercise every documented response in that area's contract test
   (`tools/dev-portal/src/contract/projects.test.ts`).
3. Run `pnpm docs:generate` and commit the regenerated `openapi.json`.

`pnpm docs:check` fails while a registered route is undocumented or a documented
one is gone, and the contract test fails when the API answers anything the area
file does not document. See [Keeping the docs correct](contributing-docs.md).
