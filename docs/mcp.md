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

| Tool | Scope | Behaviour |
| --- | --- | --- |
| `list_projects` | `project:read` | Lists only projects this client has an active grant for. |
| `read_project` | `project:read` | Project identity, bounded ticket summaries, active work and pending proposals. |
| `list_tickets` | `ticket:read` | Bounded ticket summaries for one granted project. |
| `read_ticket` | `ticket:read` | One ticket with objective, acceptance criteria, workstreams and result. |
| `list_notes` | `note:read` | Bounded note summaries (id, title, status, excerpt, updated time). Only unrefined (raw/shaping) notes unless `includePromoted` / `includeDismissed` is set; promoted notes list the tickets they produced, dismissed notes their reason. |
| `read_note` | `note:read` | One note in full, with its state, produced tickets and dismissal reason. Reads any state when the id is named. |
| `create_note` | `note:create` | Writes one raw `project_notes` row, attributed to the client. Never creates a ticket or worker. |
| `propose_work` | `work:propose` | Creates the same delegation proposal the PM uses. Delegate autonomy may start it; Review and Board leave it for a human. |

A grant is per client and per project. A client can be created and granted in
one step from a project's **Agents** tab, or with the settings endpoints:

```text
GET    /api/mcp/clients
POST   /api/mcp/clients                    { name, projectId?, scopes? }
POST   /api/mcp/clients/:id/revoke
POST   /api/mcp/clients/:id/rotate
PUT    /api/mcp/clients/:id/grants/:projectId   { scopes }
DELETE /api/mcp/clients/:id/grants/:projectId
GET    /api/mcp/calls?projectId=…
```

The settings endpoints use the existing single-user local API boundary. They do
not change the project's autonomy, worker limit, harness assignment or tracker
configuration.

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
