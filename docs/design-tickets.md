# Design workspace

Design has its own top-level native screen alongside Engineering, Planning and
Projects. It reads like the engineering view: design tickets and their harnesses
on the left, an agent conversation in the centre. The visual review lives in a
separate **Designs** tab so conversation and pixels do not fight for the same
space. The design ticket stays on the normal planning board and serves one
feature ticket. Its agent jobs, outputs and review decisions belong to Design;
they never create an engineering workstream, code branch or pull request.

## Start with intent

`New design` asks for a project, title and rough idea. It creates a feature ticket
and its linked design ticket in Backlog, defaulting to an interactive prototype.
An existing feature can also opt into `Needs design` without configuring routes,
components, tracker accounts or harnesses. The agent formalizes the brief from
the ticket instead of requiring the user to write a design specification upfront.

A refinement proposal or a PM-created/updated ticket records whether design is
required and why. Approving a required proposal creates the feature and its one
linked design ticket in the same transaction, through the same `Needs design`
path; a `not_required` decision creates only the feature. The linked design still
blocks an engineering start until a human approves and pins it, and the PM has no
tool that can approve, pin or bypass that gate.

Before the first job, the collapsed workflow settings in Design allow another
registered skill pack or output mode to replace the default. A queued job counts
as started work: the brief and workflow cannot change underneath it, and clearing
`Needs design` cannot delete its history.

## The studio

The visible workflow is three phases, not five walls of text:

1. **Discovery.** The agent frames the brief, critiques it and works out the
   direction. The studio starts the brief, approves it on the reviewer's behalf
   and keeps the agent moving through the critique so the reviewer is not
   clicking five stages to see a result. Open questions appear as agent messages
   in the conversation, and a reply answers them.
2. **Designs.** The agent must produce four materially different visual designs.
   The studio renders them side by side from the artifact's `options` array
   (self-contained HTML previews, with a readable fallback). Earlier design sets
   stay selectable and can be cited from the conversation.
3. **Handoff.** Picking one design is the only finalization action. It records
   G2 against that option, compiles the spec from it, pins the spec through G3
   and attaches it to the linked implementation ticket in one transaction. No
   worker starts.

The control-plane keeps the fixed `brief`, `critique`, `directions`, `spec` and
`handoff` stages for history and compatibility, but the client groups them into
Discovery / Designs / Handoff. Counting the designs is therefore independent of
the transcript: a run that produced a wall of text without four visual options
is visibly incomplete.

## Execution and review

1. Moving a design ticket to **In Progress**, by dragging it or editing its status,
   queues the next stage for a real design agent. `design.ticket.start` remains
   available for explicit start/retry. The selected project's allowed/default
   harness and account policy apply. The left rail chooses the harness and model
   for the next turn.
2. The worker leases the job using shared runtime capacity. Each job has a fresh
   scratch directory and the `design` purpose. Adapters use the design prompt,
   scratch harness storage and output-only completion; they skip engineering's
   git and PR finalization. Design has no engineering or PM mutation tools.
3. `design.message.send` is the studio's reply path. It becomes the notes for the
   next runnable stage: an answer during discovery refines the brief/critique,
   and an answer while the four designs are pending produces a fresh set. The
   reply is stored as a `user.message` event with the turn it triggers, so the
   transcript shows it once at the time it was sent. Stage artifacts and gate
   decisions still project from the immutable review record.
4. The worker writes `design-artifact.json` from a stage-specific JSON template
   in the objective (`apps/server/src/domain/design_artifact_contract.rs`; a test keeps it valid
   against the schema). Unambiguous shape slips — annotations keyed by section,
   a single-string `tradeoffs`, an `impact` missing a list, an echoed
   `grounding`/`currentState` — are repaired before validation; missing
   content is still an error. The API checks its stage, format,
   required content, direction ids and visual-option ids before inserting a
   version. Directions require four distinct designs in the default workflow;
   HTML specs include written design annotations. Invalid/missing artifacts fail
   visibly; production execution never substitutes the deterministic template
   compiler.
5. `design.design.pick` is the one-click finalize command. It compiles the spec
   locally from the chosen option and pins it, so a reviewer never waits on
   another agent turn after making the decision. Drafts and feedback never
   replace the pin. Engineering starts separately from the feature ticket.

The default `discovery-shotgun` pack combines Elephant–Goldfish's whole-problem
framing and fresh-eye critique with Design Shotgun's four structurally different
visual designs. Spec carries forward the chosen option, constraints, feedback,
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

Tool calls in a design run go through the same approval flow as an engineering
run. The design lease carries a run token (on its `chat_turns` row) and the
approval endpoint, with no tool verbs. A gated call, such as the script that
builds `design-artifact.json`, is allowed by the project's auto-approve, the
default rules, the playbook commands or "always allow". Anything else becomes an
`approvals` row owned by the review (`review_id`, no workstream) and an
`approval.requested` card pinned in the design conversation. Approve, Always
allow, Auto-approve all and Deny there use `approval.resolve`, as in a workstream.

Legacy project-level reviews still migrate idempotently to linked design tickets.
The old review read routes remain compatible. The deterministic compiler remains
for legacy engine tests and handoff compilation; application stage commands are
wired to the runtime queue at server startup.
