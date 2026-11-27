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
| Tool | Scope | Writes | What it does |
| --- | --- | --- | --- |
| [`list_projects`](portal/reference/mcp-tools.md#list_projects) | `project:read` | no | List the projects this client may read. |
| [`read_project`](portal/reference/mcp-tools.md#read_project) | `project:read` | no | Read one project's identity, ticket summaries, active workstreams and pending approvals. |
| [`list_tickets`](portal/reference/mcp-tools.md#list_tickets) | `ticket:read` | no | List a project's tickets with status, progress and delivery links. |
| [`read_ticket`](portal/reference/mcp-tools.md#read_ticket) | `ticket:read` | no | Read one ticket, including its objective, acceptance criteria, workstreams and latest result. |
| [`list_notes`](portal/reference/mcp-tools.md#list_notes) | `note:read` | no | List a project's rough notes with id, title, status, a short excerpt and updated time. |
| [`read_note`](portal/reference/mcp-tools.md#read_note) | `note:read` | no | Read one note's full body and state. |
| [`create_note`](portal/reference/mcp-tools.md#create_note) | `note:create` | yes | File one raw note in a project. |
| [`propose_work`](portal/reference/mcp-tools.md#propose_work) | `work:propose` | yes | Ask Autopilot to start work on an eligible ticket. |
| [`create_project`](portal/reference/mcp-tools.md#create_project) | `project:create` | yes | Create a new project with a name and optional description, optionally attaching one repository by its remote URL. |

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
| `GET /api/mcp` | Describes the MCP endpoint without authentication: transport, supported protocol versions, the bearer-token scheme and the available scopes. Tools are discovered afterwards through `tools/list`. |
| `POST /api/mcp` | Handles single or batched MCP JSON-RPC requests from an external client holding a bearer token. Supports `initialize`, `ping`, `tools/list` and `tools/call`, and answers 401 without a valid token. |
| `GET /api/mcp/calls` | Lists recorded MCP tool calls, newest first, for reviewing attribution. Accepts optional `clientId`, `projectId` and `limit` (default 50, at most 200) query parameters. |
| `GET /api/mcp/clients` | Lists all MCP clients, newest first, each with its live per-project grants. Tokens are never returned. |
| `POST /api/mcp/clients` | Creates a named MCP client and returns its token, which is shown only this once. An optional `projectId` and `scopes` also grant the client access to that project in the same step. |
| `PUT /api/mcp/clients/:id/grants/:projectId` | Creates or replaces a live client's grant on a project with the `scopes` in the body, restoring a revoked grant. An empty scope list means no access rather than deletion. |
| `DELETE /api/mcp/clients/:id/grants/:projectId` | Revokes a client's live grant on a project. Returns 404 when there is no live grant for that pair. |
| `POST /api/mcp/clients/:id/revoke` | Revokes an MCP client and all of its live grants, so its token stops working. Returns 404 for an unknown or already revoked client. |
| `POST /api/mcp/clients/:id/rotate` | Mints a new token for a live MCP client and invalidates the old one, keeping its grants. Returns the client and the new token, shown only this once. |

Auth, the serving process and the source of each: [HTTP routes](portal/reference/api-routes.md).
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
- The client never supplies a harness, account, repository, branch, approval
  decision or GitHub credential.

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
credentials, tracker sync triggers, approval decisions or a way to bypass
autonomy. It is one scoped surface over the existing PM permissions, not a
second control plane.
