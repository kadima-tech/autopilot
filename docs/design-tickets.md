# Design workspace

Design has its own top-level workbench view alongside Engineering, Planning and
Projects. The design ticket stays on the normal planning board and serves one
feature ticket. Its agent jobs, outputs and review decisions belong to Design;
they never create an engineering workstream, code branch or pull request.

## Start with intent

`New design` asks for a project, title and rough idea. It creates a feature ticket
and its linked design ticket in Backlog, defaulting to an interactive prototype.
An existing feature can also opt into `Needs design` without configuring routes,
components, tracker accounts or harnesses. The agent formalizes the brief from
the ticket instead of requiring the user to write a design specification upfront.

Before the first job, the collapsed workflow settings in Design allow another
registered skill pack or output mode to replace the default. A queued job counts
as started work: the brief and workflow cannot change underneath it, and clearing
`Needs design` cannot delete its history.

## Execution and review

1. Moving a design ticket to **In Progress**, by dragging it or editing its status,
   queues the next stage for a real design agent. `design.ticket.start` remains
   available for explicit start/retry. The selected project's allowed/default
   harness and account policy apply.
2. The worker leases the job using shared runtime capacity. Each job has a fresh
   scratch directory and the `design` purpose. Adapters use the design prompt,
   scratch harness storage and output-only completion; they skip engineering's
   git and PR finalization. Design has no engineering or PM mutation tools.
3. **Brief → G1 → Critique → Directions → G2 → Spec → G3 → Handoff**. Approvals
   continue automatically to the next human decision. Critique completion queues
   Directions. Rejection with feedback queues a replacement for that stage.
4. The worker writes `design-artifact.json`. The API checks its stage, format,
   required content and direction ids before inserting a version. HTML specs
   include written design annotations. Invalid/missing artifacts fail visibly;
   production execution never substitutes the deterministic template compiler.
5. The output takes most of the workspace. Stage navigation, version selection
   and side-by-side comparison expose current and historical artifacts. Feedback
   creates a new immutable version and records the source version in its notes.
   Agent activity and prompt provenance stay in a collapsed details panel.
6. G3 pins exactly the approved spec, compiles the handoff, attaches the spec to
   the linked feature and marks the design ticket Done. Drafts and feedback never
   replace that pin. Engineering starts separately from the feature ticket.

The default `discovery-shotgun` pack combines Elephant–Goldfish's whole-problem
framing and fresh-eye critique with Design Shotgun's three structurally different
directions. Spec carries forward the chosen direction, constraints, feedback,
states and acceptance criteria. The pack registry and fixed artifact/gate
contract keep the methodology interchangeable; existing packs and explicit
built-in prompts remain supported. A new review is needed after final handoff.

## Persistence and recovery

The existing `design_reviews`, `design_versions`, and `design_gate_decisions`
tables continue to own review history. The additive `design_executions` table
holds queued/running/completed/failed jobs, bounded activity, feedback, the exact
stage request, runtime identity and a fenced lease. A partial unique index allows
one active job per review. Gates cannot approve an output while its replacement
is in flight. Runtime id, lease id, epoch and expiry fence late/duplicate writes.

Running jobs fail with a retryable explanation after restart or heartbeat expiry;
queued jobs remain queued. Missing or disallowed harnesses produce explicit
errors. Native harness accounts are supported; accounts requiring OpenShell are
rejected before dispatch. Generated-image mode remains unavailable until a
harness actually supports it. HTML previews run in sandboxed frames with external
network requests disabled.

Legacy project-level reviews still migrate idempotently to linked design tickets.
The old review read routes remain compatible. The deterministic compiler remains
for legacy engine tests and handoff compilation; application stage commands are
wired to the runtime queue at server startup.
