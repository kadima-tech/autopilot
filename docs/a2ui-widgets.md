# A2UI widgets in conversations

An agent can show an interactive widget inside its answer, not only text. The
native chat renders it in place; the user's input goes back to the agent as an
ordinary message. Parsing and reply wording live in
`apps/native/shared/src/chat/a2ui.rs`; the view is
`apps/native/chat/src/widgets/a2ui.rs`.

## How an agent emits one

A fenced block with the info string `a2ui` and one JSON object. Text before and
after stays Markdown.

````
When should we review the first rollout?

```a2ui
{"type":"choice","title":"Review timing",
 "options":[{"label":"Friday review","detail":"This week"},{"label":"Next-week review"}],
 "submit":"Send choice"}
```
````

## Widget types that ship first

| `type` | What it shows | Reply sent |
| --- | --- | --- |
| `choice` | `title`, `options[{label, detail?}]`, a submit button (`submit`, default "Send"). | `Title: Chosen label` |
| `card` | `title`, `body?`, `actions[{label}]`: one button per decision. | `Title: Action label` |
| `form` | `title?`, `fields[{label, kind: text\|textarea\|select, options?, required?, placeholder?}]`, `submit`. | `Title` then one `Label: value` line per filled field |

`choice` and `form` are the interactive input widgets; `card` is a one-click
decision.

## Rules

- **No side effects.** A widget only returns the user's input through the
  chat's normal send path (queued or steering while a turn runs). It runs no
  command and calls no other endpoint.
- **Degrades to text.** Invalid JSON, an unknown `type`, or a widget missing
  required data (no options, a select without options, an empty title on a
  card) stays in the message as a plain `json` code block. An unclosed fence
  while the answer streams is shown as text until it closes.
- **Each widget sends once.** After sending it is locked and says so; the
  state lives with the open chat, so it is active again after the chat is
  reloaded.
- Not yet supported: images, lists of components, data binding, other widget
  types. This is a small A2UI-style subset, not the full A2UI message protocol.
