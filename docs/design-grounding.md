# Current-product grounding for design passes

A design pass no longer starts from a blank slate. Before the first stage runs,
the control plane captures a **grounding pack** for the feature and attaches it
to the design ticket's one review. Every stage artifact then carries a
current-state section derived from that pack.

## What a pack contains

- The merged commit of the project's primary repository
  (`refs/remotes/origin/<default-branch>` when available), with the exact ref
  used, the repository name/remote and the capture time.
- Screenshots of the screens in scope, stored as ordinary rows in
  `attachments` and linked by `/api/attachments/<id>`.
- The component, token and convention inventory projected from that commit:
  components from the configured component directory, tokens from the configured
  stylesheet's `:root`, and conventions observed in the scoped component source.
- `missing`: exactly what could not be captured (no repo/commit, no route for a
  named state, a screen that failed to render, an uninventoried component, a
  missing token source, a running build that does not match the named commit).
- `provisional`: true whenever anything is missing.

The pack is evidence for one pass. It is not a component library and does not
replace the design system, the component source or the repository model.

## How capture works

1. The primary repository row supplies the bare mirror and default branch.
2. The commit is resolved read-only (`rev-parse`), never by changing a branch.
3. The inventory is read from that commit (`ls-tree`, `show`).
4. Each named screen is captured with headless Chrome over CDP. Screens are
   named on the feature ticket / New design dialog as:
   - `Design studio -> / [Design]` — navigate to `/`, then click the control
     whose text contains `Design` (useful for this state-routed app).
   - `Current run -> /` — navigate and capture as-is.
   - `/settings` — a plain URL also works.
5. A named state with no route is reported as missing; it is never replaced by a
   screenshot of a different screen with the state's name attached.

Screens are captured by the project's own screenshot command, in its playbook (`configuration.playbook.capture`, set with `project.update`): a command that writes one PNG, with `{out}` and `{route}` placeholders, run without a shell in the repository's local checkout (for the Autopilot app, `pnpm native -- --capture {out} --capture-delay-ms 4000 --exit-after-capture --screen {route}`). The checkout it runs in is the first of: the repository's `source_path` on the control plane's disk; the calling workstream's own checkout, on the online computer that ran it last; a checkout recorded for the repository on an online computer (`repo_local_sources`); else a checkout of the base branch that an online computer prepares at the forge's current tip (`capture_<repoId>`, kept between captures, under a checkout lease like the Check tab's). So a canvas agent needs no folder chosen by hand while any computer with a current worker is online (`playbook_capture` in `apps/server/src/domain/design_grounding.rs`, which the canvas's capture tool reaches through `render_screen`; the calling workstream's own checkout is tried only by the Node host's `playbookScreenCapture`). `captureFallback` names the fixture or component render to use when the real window cannot repaint (a headless worker, a locked or asleep screen); `captureSurface` and `captureRoute` are the surface and screen an automatic run screenshot states. A capture that exits non-zero, writes no PNG, or writes a blank/flat image is refused with its real error, never attached as evidence. The playbook also holds `toolchains`, `run`, `runFake`, `runReal`, `test` and `rules`, which design (and later engineering) agents receive as the project's README-level instructions. A web product with no playbook falls back to headless Chrome at `AUTOPILOT_WORKBENCH_URL`. Components and tokens are found in the repository tree when no source is configured. The running product's URL is `AUTOPILOT_WORKBENCH_URL`. It is unset by default; the
same applies to `AUTOPILOT_GROUNDING_COMPONENT_DIR`,
`AUTOPILOT_GROUNDING_TOKEN_SOURCE` and `AUTOPILOT_GROUNDING_APP_SOURCE`. Point
them at the product a design pass is grounding. Without them, the pack records
the missing evidence instead of assuming a client. The API records its own
commit at boot; the pack stores both the grounding commit and the running
commit and marks a mismatch as missing evidence.

## Artifact contract

`DesignArtifact.grounding` is the authoritative pack. `DesignArtifact.currentState`
is the section the reviewer reads:

- `provenance` (repository, commit, ref, capture time, runtime verification)
- `screenshots` (linked, never supplied by the harness)
- `reuse`, `change`, `add`
- `newPatterns[]` with `whyExistingInsufficient`
- `missing`, `provisional` and a one-line `summary`

Every direction and visual option must declare `impact.reuse/change/add`; a spec
must declare `impact`. A claimed reuse name must resolve against the pack, and a
non-empty `add` requires `impact.newPatternJustification`. The platform attaches
the pack and rebuilds `currentState` from it, so a harness cannot invent a
screenshot or a commit.

Built-in artifacts also prepend a readable `## Current state (grounding)` section
to their Markdown body. Harness bodies are preserved verbatim; their structured
`currentState` is rendered beside the artifact in the studio.

## Manual verification

1. Open a design ticket whose feature names an entry route/screen.
2. Start the pass. This captures the pack before the Brief runs.
3. Open the canvas → **Current state**. Confirm the commit, screenshot links,
   inventory and reuse/change/add. If anything is missing, confirm the
   **Provisional** label and the exact missing entries.
4. Check the screenshot URL resolves (it is the existing attachment route) and
   that the component paths exist at the named commit:
   `git show <commit>:<path>`.
5. Confirm the artifact body and `currentState.provenance` cite the same commit.
6. Pick a direction whose `impact.add` is non-empty; the canvas must show its
   `whyExistingInsufficient` text before G3 is available.

## The project playbook beyond design

`configuration.playbook` (`toolchains`, `run`, `runFake`, `runReal`, `test`,
`capture`, `rules`) is the project's own instructions. Besides design passes,
every engineering run receives it in its prompt, and a reviewer can run it
before approving work:

- `workstream.verify` (`action`: `test`, `run`, `fake`, `real`, `capture`;
  `route` for a capture) sends a `workspace.exec` to the runtime that ran the
  workstream. The runtime runs the playbook command, without a shell, in that
  workstream's checkout. A test or capture waits and answers with the exit
  status, the output tail and (capture) the PNG; a run starts the app and
  returns. The PNG is stored as the latest run's published image, so it shows
  on the ticket with the run's other screenshots.
- The native Engineering view has a **Check** tab and the ticket page a
  **Check this work** section; both show only the operations the playbook has a
  command for, and say so when it has none. A capture whose PNG is blank is
  refused instead of attached (see [screenshots.md](screenshots.md)).
- The user edits the playbook on the project's Settings → Repositories page.
- An engineering run can record a command entry itself:
  `autopilot playbook set <toolchains|run|runFake|runReal|build|test|capture>
  --command "…" [--note "…"]` (tool `playbook.record`, granted to the
  engineering role and revocable like any tool; `POST
  /api/agent/tools/playbook` with the run's token). It writes that one entry
  of the run's own project and nothing else; `rules` cannot be recorded. The
  entry is marked in `configuration.playbook.recorded.<entry>` (`by: "agent"`,
  the run, the workstream, the time, the note). The note is shown to later
  runs under the entry; the mark is shown to the user beside it. The server
  owns the marks: an operator's `project.update` keeps the mark of an entry it
  left unchanged, drops the mark of one it changed or removed, and ignores
  any mark the client sends.
- The run prompt tells a run which of `run`, `test` and `capture` the project
  still lacks and how to record them, when the run has the tool.

The playbook is per project and is the only source: nothing is read from a
file in the repository, so the two cannot disagree. The cost is that an entry
takes effect for every run at once, including runs on branches that do not
have the code it needs yet; the prompt therefore asks an agent to record a
command only once it works from the main branch and to say so in the note
when it depends on its own change. Reading entries from a file in the
checkout instead would need the worker to send them with each lease, since
the control plane no longer reads repository contents.
