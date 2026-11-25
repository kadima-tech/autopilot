# Design canvas (`autopilot.canvas`)

A canvas the user and the design agent edit together, with one toolset.

- **Document.** One per project, in the plugin's storage: rooms and frames.
  The `app` room is the product as it is; `proposal` rooms are design-shotgun
  directions for a feature (lettered A, B, …, one of them current). A frame is
  a screen (heading, detail, one action whose `next` link is the flow). Its
  look is a design: an element tree (`design.ts`: boxes with auto-layout,
  text, images and icons, each with a role such as button or input, coloured
  with the design tokens) that the app draws natively and the user selects
  and edits element by element. Older frames hold a full HTML page or an
  image instead.
- **Several applications.** A project may hold more than one application (a
  web app and a mobile app). Every room has an `application` name: an app
  room is that application as it is, one per application
  (`room.add role "app" application "Web"`), and a proposal room names the
  application it is a direction for, so it merges into that app's room and
  is an alternative only to directions for the same feature of the same
  application. An empty `application` is the project's only application, so
  single-app projects and stored canvases (which read with it empty) behave
  as before. Proposals stay whole units: `application` is per room, not per screen.
- **One set of operations** (`canvas.ts`): `room.add|update|remove|current|merge`,
  `rooms.combine`, `frame.add|update|remove`, `node.add|update|move|remove` for a design's
  elements. The Canvas view sends them to
  `POST /api/canvas/:projectId/ops`; agents send them with
  `autopilot tool autopilot.canvas.apply`. A batch applies whole or not at all.
- **Review.** A user's batch applies at once. An agent's applies at once only
  inside its own open proposals; anything else waits as the pending change,
  which the user applies, refreshes when the canvas moved on, or dismisses.
- **History.** Every change is a version (who, what). Undo, redo and restore
  put an earlier version back as a new one.
- **Agent.** The canvas has its own design agent: one conversation per
  project (`POST /api/canvas/:projectId/agent`, kind `canvas`), shown in the
  Canvas view's Agent tab and not listed in Planning. Its turns run on the
  `canvas` chat surface: the platform's canvas agent rules, this plugin's
  instructions and the tools granted to the `canvas` role. Each turn resumes
  the same harness session (the workspace is kept per conversation), and
  images attach like in any chat. It is never a PM breakout or an engineering
  run.
- **Mapping the app.** The app room shows each screen of the product rebuilt
  as a design frame from canvas elements, so every part is selectable; the
  agent is refused a screenshot or HTML frame in the app room.
  `autopilot.canvas.capture` screenshots one screen with the project's
  playbook `capture` command (run in a checkout on a connected computer: the agent's own workstream's, one recorded for the repository, or one an online computer prepares from the base branch; see `docs/design-grounding.md`) and
  returns it to the agent as a reference file (`files: [{name, data}]`,
  which the `autopilot tool` command writes under `.autopilot/tool-files`);
  it never changes the canvas. A render that outlasts the call is kept for
  ten minutes and collected by calling again. Where the elements cannot
  express something the agent uses the nearest one and notes the gap
  ("Gap: …") on the frame. "Map the current app" asks for this; the
  temporary "Redo discovery" button on the canvas removes the app room as
  the user's edit (proposal rooms stay) and asks again from scratch. Agent
  changes to the app room wait for review on the same revision and
  accumulate, so the screens are applied together.
- **Resetting a design ticket.** "Reset…" on a ticket's isolated canvas
  asks first, then `POST /api/canvas/:projectId/tickets/:ticketId/reset`
  stops the sub-agent's running turn, replaces its conversation with a
  fresh one (the core's `planning/canvas` with `fresh`, so no harness
  session or transcript carries over and the old turn's tool token stops
  working) and empties the isolated canvas as a new version with nothing
  chosen. The brief, the view it was picked up for, the application canvas
  and other tickets' canvases stay; the app then asks the new conversation
  for round 1. A canvas whose stored document no longer reads is reset the
  same way.
- **Proposals are whole units.** On a ticket's isolated canvas a proposal is
  one direction that may span several screens and flow states: frames of one
  round that share a `proposal` id (`frame.add|update … proposal`) are one
  proposal; a frame without one is a proposal by itself (its key is its id).
  Choosing, approving and "Use this" attach to the proposal, never a screen,
  and approval pins every screen of it in the spec. **Iteration** spawns new
  proposals in a new round (never editing a round): under each proposal the
  Canvas view offers Change, Reference, Combine, Sketch, Save edits and Area,
  each starting a message to the design agent that names the mode and the
  proposal.
- **Approving a proposal.** Choosing a proposal (`…/tickets/:ticketId/choose`)
  only marks it; `POST /api/canvas/:projectId/tickets/:ticketId/approve`
  commits it. It is refused, with what to change, when the project's
  workflow does not carry `design.approved` from the Canvas node to an
  engineering node (the default workflow links Canvas → Engineering), and
  nothing is written, so the user can fix it and approve again. Otherwise
  the proposal becomes the design ticket's approved spec (`approveDesignProposal`
  in `apps/api/src/domain/design-review.ts`, the same pin as the studio's
  G3): the feature ticket gets the pinned design, the design ticket is done,
  and the ticket's canvas is closed to further choices and resets.
- **Storage.** A plugin value is at most 256 KB; the document is kept in
  parts when larger, and history is a list of summaries with each version
  stored on its own (older single-list history still reads and moves over
  on the next change).
