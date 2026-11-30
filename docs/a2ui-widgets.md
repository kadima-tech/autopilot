# A2UI in conversations

An agent can draw interactive UI inside its answer with **A2UI v1.0**
(<https://a2ui.org>, `specification/v1_0` of github.com/a2ui-project/a2ui). The
native chat renders it from its own controls; the user's input goes back to the
agent as A2UI messages. Code: pure logic in
`apps/native/shared/src/chat/a2ui/`, the view in
`apps/native/chat/src/widgets/a2ui.rs`. What an agent is told is the `ui.a2ui`
prompt part (below).

## How agents learn A2UI

The instructions are the prompt part `ui.a2ui`: its text is `A2UI_PROMPT` in
`packages/contracts/src/prompt-parts.ts` (Rust reads it from the generated
constants, `prompt_parts::a2ui_prompt`). The injection point is prompt
assembly, `composePrompt` / `compose_prompt`, which every harness gets its
prompt from on every turn, so it applies the same way to all of them: the text
follows the rules in `system` (Claude's system-prompt channel) and ends
`combined` (Codex, dsh, Grok, OpenCode, Antigravity).

A surface gets the part only when its node container grants it
(`packages/contracts/src/node-containers.json`), and it grants it only when its
transcript is the native chat, which renders A2UI and sends the user's actions
back: workstream, planning, breakout, canvas and supervisor. Surfaces where
A2UI is unavailable do not get it: design (its output is a JSON artifact),
review and discovery (a JSON file, no conversation), and voice turns (the reply
is spoken; a voice turn's parts are replaced with `role.voice`). A plugin
container adds `"ui.a2ui"` to its `prompt` when its conversation is drawn by
the chat view. The renderer's tests check that the example in the instructions
renders.

## Transport binding

A2UI is transport-agnostic, so this app defines how it rides on chat text
(`transport.rs`):

- **Agent → renderer**: a fenced block with info string `a2ui`; body is a JSON
  array of messages, one message, or JSONL (JSONL renders progressively while
  the fence is open). Prose around it stays Markdown. A surface is drawn where
  its `createSurface` appeared; later messages update it in place, and the
  state is rebuilt from the transcript, so it survives a reload.
- **Renderer → agent**: the user's message holds an `a2ui` block with an array
  of `action` / `error` / `rendererFunctionResponse` messages. For surfaces
  with `sendDataModel`, an `a2ui-metadata` block carries
  `a2uiRendererDataModel` (also attached to messages typed in the composer).
  The transcript shows the action's `userMessage`, not the JSON.
- **Capabilities** are session-level: one catalog, the basic catalog
  (`transport::capabilities`, `A2UI_PROMPT`).
- Errors and function responses are sent automatically once the agent's turn
  ends, and only if the user has not spoken since (stale ones are dropped).

## What is implemented

| Area | Status |
| --- | --- |
| Messages | `createSurface` (inline `components`/`dataModel`/`sendDataModel`/`metadata`), `updateComponents`, `updateDataModel` (upsert, `null` deletes, root replace), `deleteSurface`, `callRendererFunction` → `rendererFunctionResponse`, `agentFunctionResponse`; strict envelope validation; `INTEGRITY_ERROR` for reused/unknown surface IDs |
| Catalog | All 18 basic components and 14 functions, validated against their schemas, `@catalogId` resolution with **no fallback**, `@checks`, `@accessibility`, `@metadata`, `@@` escaping |
| Data | JSON Pointer, relative paths in template scopes, two-way binding, `@index`, `formatString` `${…}` incl. nested calls |
| `regex` | The A2UI dialect, its static safety check and 4,096-code-point cap (own engine, `regex_dialect.rs`) |
| Errors | `VALIDATION_FAILED` with JSON Pointer path, `EXPRESSION_ERROR`, `EXECUTION_ERROR`, `INVALID_FUNCTION_CALL`; invalid components are skipped, the rest render |

## Known gaps (not covered by the protocol's required behaviour here)

- `callAgentFunction` is never sent: every function of the advertised catalog
  runs locally, and calls to functions outside the catalog are rejected at
  validation. `agentFunctionResponse` is accepted but answered with an error
  since nothing is waiting.
- All basic functions are `rendererOnly`, so an agent's `callRendererFunction`
  is always answered with `INVALID_FUNCTION_CALL`, as the spec requires.
- No inline catalogs, custom catalogs or catalog mixing (only the basic one is
  advertised). `allowedParents`/`allowedChildren` are not used by that catalog.
- Rendering limits of the GPUI toolkit: `Video`/`AudioPlayer` show a row with
  an "Open" button (system player) instead of an inline player; `DateTimeInput`
  is a validated text field writing ISO 8601 (no native picker); icons are
  Unicode glyphs; `Image` uses gpui's loader (remote images show only if the
  app has an HTTP client, otherwise the description placeholder). `@accessibility`
  `hidden` is honoured; `label`/`description`/`live` are parsed and resolved
  but GPUI 0.2 has no accessibility API to hand them to.
- `formatDate` has no time-zone database: offsets are converted to UTC,
  offset-less values are shown as written. Number/currency formatting is en-US.
- An input whose `value` is not a data binding is shown but its edits are not
  kept (the spec requires a binding for edits to reach the model).

## Safety

A surface has no side effects of its own: user input only edits the surface's
data model or returns `action` messages through the chat's normal send path.
`openUrl` runs only from a button action and only for absolute http(s) URLs;
media URLs follow the spec's scheme allowlist. A message that cannot be read
stays in the transcript as a JSON code block.
