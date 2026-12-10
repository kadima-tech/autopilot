# Technical debt plugin

Finds, records and prioritises technical debt as workflow-graph nodes. Its
server half is native: `apps/server/src/plugins/tech_debt.rs`. Installing
the plugin adds nothing to a project: a project opts in by listing the nodes.
A debt node never blocks a ticket or a merge.

## Nodes

- `autopilot.tech-debt/post-merge` (capability `debt.post_merge`) subscribes
  to `pr.merged`. Engineering emits it when a workstream's change request is
  merged (`CommandService.recordIntegrated`); link Engineering to this node
  with that trigger. The handler reads the merged workstream's transcript
  (`workstream_transcript`) and the change's diff (`read_change_diff`) and queues
  one agent turn that reports shortcuts the agent took and debt the change
  created or revealed.
- `autopilot.tech-debt/scanner` (capability `debt.scan`) subscribes to
  `debt.scan_requested`, or is started by the Project Lead's `scan` tool. It
  reads the project's repositories on its own, outside any ticket run. Node
  turns have no checkout, so the agent clones each remote read-only itself; one
  it cannot read goes in `couldNotInspect`.

Both write `debt.json` (`parse_output`). `record_debt_turn` turns it into items
(description, location, why it matters, priority, origin and a link to the ticket,
workstream and pull request) and a check. A check that found nothing is recorded
as `checked` with zero findings. An unreadable or failed turn is a `failed` check
and nothing else; no handler emits an event or throws.

## Where it shows

The workstream's Stages tab gets a Technical debt stage after Review
(`apps/server/src/domain/stages.rs`, read from the node turn's `debt.json`).
The Project Lead reads the whole record, scan findings included, with
`autopilot.tech-debt.list`.

## Reporting and status

Each check that records items not reported before files one note in the project's
note inbox (`project_notes`, captured via `tech-debt`, keyed `debt-check:<turn>`), which
the Project Lead's turn brief and the user's notes screen both show. Only new
items are listed: a finding already on record is not reported again, and a
dismissed one stays dismissed. A solved item found again reopens and is reported
again in a new note. Status is `open`, `solving`, `done` or `dismissed`. `done` follows
the merge of a ticket made from a `solve` brief (the brief carries a "Technical debt
item: <id>" line that the merge finds, so it works whatever workstream does the work)
or an answered `resolve` question; `dismissed` an answered `dismiss` question. Every
status change rewrites the note that reported the item (its lines show each item's
status), and the note is archived out of the inbox once none of its items is open.
Failing to file or update a note is logged and never fails the check or the merge.

## The Project Lead acts only after asking

`ask` records a question for the user about one item (solve it, prioritise it
at a proposed priority, mark it resolved or dismiss it). `act` refuses until the user has sent a message in that
planning conversation after the question. A yes to prioritising sets the
priority. A yes to solving marks the item `solving` and returns a ticket brief for
`planning.action`; the approval card, project autonomy and worker-start rules
apply as for any ticket. The plugin starts no workstream itself.
