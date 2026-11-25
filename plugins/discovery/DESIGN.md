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

The container subscribes to `ticket.ready` and emits `ticket.ready` and
`work.state_changed`.

A feature start delivers `ticket.ready` from the entry. When a discovery
capability receives it, the handler queues a node turn (`host.turns`,
prompt `role.discovery`, output `discovery.json`). The start waits. When
the worker finishes, `onDiscoveryResult` judges the JSON (`assess.ts`):

| Outcome | Record on the ticket | Event emitted, from this node |
|---|---|---|
| `ready` | `proceed`, with the brief and repository | `ticket.ready` |
| `split` | `split_proposed`, one package per repository | `work.state_changed` |
| `blocked` | `blocked`, with what unblocks it | `work.state_changed` |
| `needs_human` | `needs_human` | `work.state_changed` |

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
