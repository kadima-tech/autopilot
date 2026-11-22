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
- **Rendering the app.** `autopilot.canvas.capture` screenshots one screen
  with the project's playbook `capture` command (run in the repository's
  local checkout) and puts it in an image frame, reviewed like any agent
  change. "Map the current app" asks the agent to do this for every screen;
  agent changes waiting for review on the same revision accumulate, so the
  screens are applied together. A capture that takes longer than the tool
  call waits finishes in the background and lands when done.
