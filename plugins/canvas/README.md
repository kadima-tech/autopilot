# Design canvas (`autopilot.canvas`)

A canvas the user and the design agent edit together, with one toolset.

- **Document.** One per project, in the plugin's storage: rooms and frames.
  The `app` room is the product as it is; `proposal` rooms are design-shotgun
  directions for a feature (lettered A, B, …, one of them current). A frame is
  a screen (heading, detail, one action whose `next` link is the flow), a full
  HTML page or an image.
- **One set of operations** (`canvas.ts`): `room.add|update|remove|current|merge`,
  `rooms.combine`, `frame.add|update|remove`. The Canvas view sends them to
  `POST /api/canvas/:projectId/ops`; agents send them with
  `autopilot tool autopilot.canvas.apply`. A batch applies whole or not at all.
- **Review.** A user's batch applies at once. An agent's applies at once only
  inside its own open proposals; anything else waits as the pending change,
  which the user applies, refreshes when the canvas moved on, or dismisses.
- **History.** Every change is a version (who, what). Undo, redo and restore
  put an earlier version back as a new one.
- **Agents.** The design agent is a "Design canvas" breakout of the project's
  PM (`POST /api/canvas/:projectId/agent`), shown in the Canvas view's Agent
  tab. The first pass (`POST /api/canvas/:projectId/discover`) is an
  engineering task that maps the app's screens and flows into the app room,
  because only an engineering run has the repository checked out.
