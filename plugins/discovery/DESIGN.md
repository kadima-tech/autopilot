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

Projects that have not saved a workflow, and saved workflows that do not
link `ticket.ready` to discovery, keep the in-run prompt. The node is
opt-in. The preset is not changed.

Design (`runDesignStage`) stays the design node's work. Discovery only
notices a missing or unfinished design and blocks. The planning
conversation stays the lead. It does not run this judgement. A split is
still a proposal: the node does not create the child tickets. A person
accepts it with the existing decision, which now also sees each package's
repository.

## Events

The container subscribes to `ticket.ready` and emits `ticket.ready` and
`work.state_changed`.

A feature start on a saved workflow delivers `ticket.ready` from the
workflow entry. When a discovery capability receives it, the handler
reads every repository in the project and judges a snapshot (`assess.ts`):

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
whose capability is `engineering`. No such link, no worker. Unset projects
do not take this path.

`ci` and `contracts` are not guessed. The `ticket.ready` payload may carry
`signals` per repository (`green`, `red`, `pending`, `none`, `unknown`).
`none` means no check was supplied and does not block. `unknown` means a
check exists and was not read, and blocks the repositories this package
would touch. Red CI or broken contracts on a repository it does not touch
are named on the brief and do not block it.

## Outcome

`assessDiscovery` is pure. Blocked wins over needs-a-person, then split,
then ready. Findings that did not win stay on the outcome, including a
split withheld because something else blocked. A bug is not ready until a
reproduction is on the snapshot. A design ticket is not judged.
