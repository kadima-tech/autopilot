# Discovery node

Discovery judges a work package before engineering changes code. It is a
plugin container, capability `discovery` (`autopilot.discovery/agent`).
Installing the plugin does not add it to a project. A project opts in by
listing the node and linking events to it. Another plugin can provide
`discovery` the same way; the start path matches the capability, not this
plugin's id.

## What moves out of engineering

Today an engineering run starts in discovery. `prepareDiscoveryRun` appends
the discovery prompt when the lease is granted, and the engineering agent
records `proceed`, `split` or `blocked` with `autopilot discovery record`.
The same run then implements, unless it stopped for a person.

On a project that routes `ticket.ready` to a discovery node, that judgement
happens first and is stored on the ticket. A `ready` outcome is `proceed`,
so the engineering run's prompt is empty: `prepareDiscoveryRun` already
skips a settled record. The engineer still re-runs a bug reproduction at the
pull request (`proveReproduction`). That proof stays with engineering.

The default workflow, and any saved workflow that does not link
`ticket.ready` to discovery, keeps the in-run prompt. The node is opt-in.
The preset is not changed.

Design (`runDesignStage`) stays the design node's work. Discovery only
notices a missing or unfinished design and blocks. On `split`, the Project
Lead creates the child tickets from `work.state_changed` and does not start
them. `needs_human` stays its own status.

## Events

The container subscribes to `ticket.ready` and `design.approved` and emits
`ticket.ready` and `work.state_changed`.

`design.approved` lets a project put discovery between Design and
Engineering. A finished design can still span several repositories, or
affect work already in flight, so its implementation is judged like any
other package. Discovery is the node that makes that judgement. It already
reads the ticket's design status and reports split, block and question back
to the lead. Routing the design through the Project Lead would only relay
it: the lead would hand `ticket.ready` to discovery anyway. That adds a
turn that judges nothing new, and it fixes a route that the workflow should
leave to the project. The pinned spec still reaches engineering. At
kick-off, `approved_design_reaches_engineering` (`apps/server/src/domain/design_handoff.rs`) accepts
`design.approved` that goes to engineering directly, or to discovery whose
`ticket.ready` is linked on to engineering. A discovery node with no line on
to engineering does not count.

A feature start delivers `ticket.ready` from the entry. When a discovery
capability receives it, the handler queues a node turn (prompt
`role.discovery`, output `discovery.json`). The start waits. When the worker
finishes, the result is judged (`assess_discovery`). The server half is
native: `apps/server/src/plugins/discovery.rs` (the handler and the snapshot)
and `discovery_assess.rs` (the judgement).

| Outcome | Record on the ticket | Event emitted, from this node |
|---|---|---|
| `ready` | `proceed`, with the brief and repository | `ticket.ready` |
| `split` | `split_proposed`, one package per repository | `work.state_changed` |
| `blocked` | `blocked`, with what unblocks it | `work.state_changed` |
| `needs_human` | `needs_human` | `work.state_changed` |

A `blocked` gap can carry a `request`: a repository to link or a value to
supply. The lead (`discovery-requests.ts`) raises it through the PM's own
flows before the ticket starts: the add-repository approval card and the
configuration request. When every request is granted the ticket starts again;
declining a repository leaves it blocked, with the reason on its discovery.

The built-in planning container subscribes to `work.state_changed`, so a link
from discovery to the lead delivers the split, the block and the question.
A target that does not subscribe does not receive it.

The worker starts only when that `ticket.ready` is delivered on to a node
whose capability is `engineering`. The engineering container starts it
when the payload is `fromDiscovery`. No such link, no worker.

CI on a default branch, red or unreadable, is named on the brief and does
not block. It is assumed fixed by the time the work starts, including on a
repository this package does not touch. Broken contracts on a repository
the package would touch still block.

## Outcome

`assessDiscovery` is pure. Blocked wins over needs-a-person, then split,
then ready. Findings that did not win stay on the outcome, including a
split withheld because something else blocked. A bug is not ready until a
reproduction is on the snapshot. A design ticket is not judged.
