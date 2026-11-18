# Head of Product

The Head of Product lives in the Projects view, the home for everything above a
single project. Its one front door is **Across projects › Head of Product** in
the Projects sidebar; the `supervisor.open` intent and every "Open Head of
Product" button resolve there. Planning's All Work tab no longer shows it:
Planning works on one project, so All Work asks for a project and links here.
(Layouts saved while it lived in Planning are re-routed: an intent target that
no longer declares the intent follows the view that does.)

Its Conversation,
Project overview and Delegations tabs follow the selected `planning-views` option
from directions v3 (`dver_14603c169d`) and the annotations on pinned spec v1
(`dver_ef3d79e90a`, review `dreview_54d0cf5adf`). The native sidebar and shared
chat, report cards, project destinations and Planning board are reused.

The overview reads existing PM report events and current workstream attention.
Lifecycle stage is separate from health. Blocked, at-risk and needs-decision
conditions can overlap; attention counts each project once. A newer report from
unrelated work cannot hide an unresolved escalation. Resolving an attention item
removes its reply affordance without deleting its source report.

PM source time and supervisor read time are separate. Missing, partial and older
coverage are explicit. Reports older than 24 hours remain inspectable but do not
certify current health. A project with unreported work also cannot be certified
healthy merely because another workstream reported successfully. The overview
refreshes on stream hints and every 15 seconds to recover missed hints.

Portfolio questions run as a read-only supervisor conversation on a runtime that
advertises `supervisorChat`. It uses the existing harness fallback order, scratch
runner, unified chat store and lease fence. It receives portfolio reports and an
authorized transcript, no repository workspace or tool grants. Older runtimes
never receive this new role. Without a usable supervisor runtime, the conversation
explicitly falls back to a sourced portfolio report, without claiming to have
used an agent.

Choose **Delegate to PM** or **Reply to PM** to bind the composer to one project.
A reply also binds its originating PM and source report. Inspecting another
project does not change that binding. Discussing a different project's source
cannot insert its contents into a draft bound to another PM. Portfolio questions
never broadcast instructions. PM instructions use the same PM chat enqueue path,
harness policy, autonomy rules and approval controls as direct PM messages.

Delegations distinguish queued, PM acknowledged, PM responded, failed and
cancelled. A completed PM response is not a completed engineering outcome; the
originating project's source report establishes that. Project/PM/board links
reuse the existing native screens, and source replies open their exact PM thread.

A delivery retry keeps its original text, project and request key. An uncertain
write prevents retargeting or starting another operation. The server also
reconciles a PM enqueue that survived an API crash before its supervisor receipt
was stored. Changed or resolved escalation sources require a refresh.

## Access boundary

The current control plane has one authenticated operator, not multiple user
accounts or per-user project memberships. The supervisor uses precisely that
existing operator-visible project set; it introduces no additional entitlement.
Worker and planning-tool tokens cannot read the portfolio routes. Every dispatch
resolves its project again. Deleted projects disappear from reports, delegations
and retained conversation context. Native cached older pages are discarded when
the authorized scope changes. An agent answer is withheld if its project scope
changes while queued or running.

The supervisor cannot approve, merge, deploy, change project autonomy or perform
engineering. Automatic engineering execution remains outside this feature.
The chat has no voice controls: talking to Autopilot is the app-wide voice
mode in the status bar, which has its own conversation (see "Voice mode" in
`docs/architecture/03-native-surfaces.md`). Delegation is deliberately explicit: the agent can recommend a PM, and
the user chooses its destination before an instruction is sent.
