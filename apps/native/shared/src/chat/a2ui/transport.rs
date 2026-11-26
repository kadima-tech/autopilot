//! How A2UI messages travel in this app's conversations.
//!
//! A2UI is transport-agnostic (the spec lists AG-UI, A2A, MCP, SSE,
//! WebSockets, REST). A conversation here is a stream of text messages, so
//! this binding carries A2UI as fenced blocks inside them:
//!
//! - **Agent to renderer**: a fenced block with the info string `a2ui` whose
//!   body is a JSON array of messages (`agent_to_renderer_list.json`), one
//!   message object, or JSONL (one message per line, which renders
//!   progressively while the fence is still open). Text around a block stays
//!   Markdown.
//! - **Renderer to agent**: the user's message text, then a fenced `a2ui`
//!   block holding a JSON array of renderer-to-agent messages
//!   (`renderer_to_agent_list.json`): an `action`, an `error`, a
//!   `rendererFunctionResponse`. When a surface sets `sendDataModel`, a
//!   second block with the info string `a2ui-metadata` carries
//!   `a2uiRendererDataModel` (the transport "metadata" of the spec).
//! - **Capabilities** are session-level in this binding: the renderer's
//!   `a2uiRendererCapabilities` is [`capabilities`], and
//!   [`AGENT_INSTRUCTIONS`] tells an agent what it may send.

use super::catalog::BASIC_CATALOG_ID;
use super::message::{Message, VERSION};
use serde_json::{json, Value};

pub const FENCE: &str = "a2ui";
pub const METADATA_FENCE: &str = "a2ui-metadata";

/// One message of a block: its JSON, or why it is not JSON.
pub type Item = Result<Value, String>;

/// A fenced `a2ui` block.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub items: Vec<Item>,
    pub body: String,
    pub closed: bool,
}

/// A message's text, in order: Markdown, and the blocks between it.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Markdown(String),
    Block(Block),
}

/// A fenced block with one of this binding's info strings.
#[derive(Debug, Clone, PartialEq)]
struct Fence {
    info: &'static str,
    body: String,
    closed: bool,
}

enum Scanned {
    Text(String),
    Fence(Fence),
}

fn scan(text: &str) -> Vec<Scanned> {
    let mut out = Vec::new();
    let mut prose = String::new();
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let info = [FENCE, METADATA_FENCE]
            .into_iter()
            .find(|info| line.trim_end() == format!("```{info}"));
        let Some(info) = info else {
            prose.push_str(line);
            continue;
        };
        if !prose.is_empty() {
            out.push(Scanned::Text(std::mem::take(&mut prose)));
        }
        let mut body = String::new();
        let mut closed = false;
        for next in lines.by_ref() {
            if next.trim_end() == "```" {
                closed = true;
                break;
            }
            body.push_str(next);
        }
        out.push(Scanned::Fence(Fence { info, body, closed }));
    }
    if !prose.is_empty() {
        out.push(Scanned::Text(prose));
    }
    out
}

/// The messages in a block's body. A closed block is one JSON document (an
/// array or an object) or JSONL; an open one yields the complete lines that
/// are messages, so a streaming surface renders as it arrives.
pub fn items(body: &str, closed: bool) -> Vec<Item> {
    if closed {
        match serde_json::from_str::<Value>(body.trim()) {
            Ok(Value::Array(items)) => return items.into_iter().map(Ok).collect(),
            Ok(value @ Value::Object(_)) => return vec![Ok(value)],
            Ok(_) => return vec![Err("expected a message object or an array of them".into())],
            Err(_) => {}
        }
    }
    let complete = if closed {
        body
    } else {
        // The last line may be half written.
        body.rfind('\n').map_or("", |at| &body[..=at])
    };
    complete
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| match serde_json::from_str::<Value>(line) {
            Ok(value) => Some(Ok(value)),
            Err(error) if closed => Some(Err(error.to_string())),
            Err(_) => None,
        })
        .collect()
}

/// Split an agent message into Markdown and `a2ui` blocks.
pub fn parts(text: &str) -> Vec<Part> {
    scan(text)
        .into_iter()
        .filter_map(|piece| match piece {
            Scanned::Text(text) => Some(Part::Markdown(text)),
            Scanned::Fence(f) if f.info == FENCE => Some(Part::Block(Block {
                items: items(&f.body, f.closed),
                body: f.body,
                closed: f.closed,
            })),
            // Metadata has no meaning in an agent's message; keep it readable.
            Scanned::Fence(f) => Some(Part::Markdown(format!("```json\n{}```\n", f.body))),
        })
        .collect()
}

/// What to draw for an agent message, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Markdown(String),
    /// The surface a `createSurface` in this message made, drawn here.
    Surface(String),
    /// A block with something this renderer could not read, shown as code.
    Unrendered(String),
}

pub fn layout(text: &str) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut created: Vec<String> = Vec::new();
    let markdown = |pieces: &mut Vec<Piece>, text: String| {
        if !text.trim().is_empty() {
            pieces.push(Piece::Markdown(text));
        }
    };
    for part in parts(text) {
        match part {
            Part::Markdown(text) => markdown(&mut pieces, text),
            Part::Block(block) => {
                let mut unreadable = false;
                for item in &block.items {
                    match item.as_ref().map(Message::parse) {
                        Ok(Ok(Message::CreateSurface(create))) => {
                            if !created.contains(&create.surface_id) {
                                created.push(create.surface_id.clone());
                                pieces.push(Piece::Surface(create.surface_id));
                            }
                        }
                        Ok(Ok(_)) => {}
                        Ok(Err(_)) | Err(_) => unreadable = true,
                    }
                }
                if unreadable && block.closed {
                    pieces.push(Piece::Unrendered(block.body));
                }
            }
        }
    }
    if pieces.is_empty() {
        pieces.push(Piece::Markdown(String::new()));
    }
    pieces
}

/// The `a2uiRendererCapabilities` this renderer declares.
pub fn capabilities() -> Value {
    json!({"a2uiRendererCapabilities": {VERSION: {"supportedCatalogIds": [BASIC_CATALOG_ID]}}})
}

/// A user message carrying renderer-to-agent messages (and, when a surface
/// asks for it, the data model as metadata) after `text`.
pub fn outbound(text: &str, messages: &[Value], data_model: Option<&Value>) -> String {
    let mut out = String::new();
    if !text.trim().is_empty() {
        out.push_str(text.trim_end());
        out.push_str("\n\n");
    }
    if !messages.is_empty() {
        out.push_str(&format!("```{FENCE}\n{}\n```\n", Value::Array(messages.to_vec())));
    }
    if let Some(model) = data_model {
        out.push_str(&format!("```{METADATA_FENCE}\n{model}\n```\n"));
    }
    out
}

/// `a2uiRendererDataModel` for the transport metadata.
pub fn data_model_metadata(surfaces: serde_json::Map<String, Value>) -> Value {
    json!({"a2uiRendererDataModel": {"version": VERSION, "surfaces": surfaces}})
}

/// What a user message reads as in the transcript: its text without the
/// protocol blocks, or a line describing them. `None` when the message has no
/// A2UI block.
pub fn visible_user_text(text: &str) -> Option<String> {
    let scanned = scan(text);
    if !scanned.iter().any(|s| matches!(s, Scanned::Fence(_))) {
        return None;
    }
    let prose: String = scanned
        .iter()
        .filter_map(|s| match s {
            Scanned::Text(text) => Some(text.as_str()),
            Scanned::Fence(_) => None,
        })
        .collect();
    if !prose.trim().is_empty() {
        return Some(prose.trim().to_owned());
    }
    let first = scanned.iter().find_map(|s| match s {
        Scanned::Fence(f) if f.info == FENCE => items(&f.body, f.closed).into_iter().find_map(Result::ok),
        _ => None,
    });
    Some(match first {
        Some(message) if message.get("action").is_some() => {
            let action = &message["action"];
            match action.get("userMessage").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                Some(message) => message.to_owned(),
                None => format!("Sent “{}”", action.get("name").and_then(Value::as_str).unwrap_or("action")),
            }
        }
        _ => "Reported a UI problem to the agent".to_owned(),
    })
}

/// What an agent needs to know to draw A2UI in this app.
pub const AGENT_INSTRUCTIONS: &str = r#"You can show interactive UI in this conversation with A2UI v1.0 (https://a2ui.org). Put the messages in a fenced block whose info string is `a2ui`, as a JSON array (or one message per line); prose around the block stays Markdown.

- The renderer supports exactly one catalog: https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json (Text, Image, Icon, Video, AudioPlayer, Row, Column, List, Card, Tabs, Modal, Divider, Button, TextField, CheckBox, ChoicePicker, Slider, DateTimeInput, and the catalog's functions). Set that `catalogId` in `createSurface`; there is no fallback.
- Every `surfaceId` must be new for the whole conversation. One component must have the ID `root`.
- Use `updateComponents` / `updateDataModel` / `deleteSurface` in later messages to change a surface.
- When the user presses a Button with an `event` action, their next message contains an `a2ui` block with an `action` message (name, surfaceId, sourceComponentId, timestamp, context). If a surface sets `sendDataModel`, an `a2ui-metadata` block carries its data model. Problems with your messages come back as `error` messages.

Example:

```a2ui
[{"version":"1.0","createSurface":{"surfaceId":"review_timing","catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json","components":[
 {"id":"root","component":"Card","child":"col"},
 {"id":"col","component":"Column","children":["q","pick","go"]},
 {"id":"q","component":"Text","text":"When should we review the first rollout?"},
 {"id":"pick","component":"ChoicePicker","options":[{"label":"Friday review","value":"fri"},{"label":"Next-week review","value":"next"}],"value":{"@path":"/when"}},
 {"id":"go_label","component":"Text","text":"Send choice"},
 {"id":"go","component":"Button","variant":"primary","child":"go_label","action":{"event":{"name":"choose_review","userMessage":"Chose a review time","context":{"when":{"@path":"/when"}}}},"@checks":[{"condition":{"@call":"required","args":{"value":{"@path":"/when"}}},"message":"Choose one"}]}
],"dataModel":{"when":[]}}}]
```"#;

#[cfg(test)]
mod tests {
    use super::*;

    const CREATE: &str = r#"{"version":"1.0","createSurface":{"surfaceId":"s1","catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json","components":[{"id":"root","component":"Text","text":"hi"}]}}"#;

    #[test]
    fn bodies_are_an_array_an_object_or_jsonl() {
        assert_eq!(items(&format!("[{CREATE}, {CREATE}]"), true).len(), 2);
        assert_eq!(items(CREATE, true).len(), 1);
        assert_eq!(items(&format!("{CREATE}\n{CREATE}\n"), true).len(), 2);
        assert!(items("{nope", true)[0].is_err());
        assert!(items("3", true)[0].is_err());
    }

    #[test]
    fn an_open_block_yields_only_complete_message_lines() {
        let half = &CREATE[..CREATE.len() / 2];
        assert_eq!(items(&format!("{CREATE}\n{half}"), false).len(), 1);
        assert_eq!(items(&format!("{CREATE}\n"), false).len(), 1);
        assert!(items(CREATE, false).is_empty());
        assert!(items("[\n  {\"a\": 1},\n", false).is_empty());
    }

    #[test]
    fn layout_places_surfaces_between_the_prose() {
        let text = format!("Before.\n\n```a2ui\n{CREATE}\n```\n\nAfter.");
        let pieces = layout(&text);
        assert_eq!(pieces.len(), 3);
        assert!(matches!(&pieces[0], Piece::Markdown(t) if t.starts_with("Before.")));
        assert_eq!(pieces[1], Piece::Surface("s1".into()));
        assert!(matches!(&pieces[2], Piece::Markdown(t) if t.trim() == "After."));
        assert_eq!(layout("Hello\n\n```rust\nlet a = 1;\n```\n"), vec![Piece::Markdown("Hello\n\n```rust\nlet a = 1;\n```\n".into())]);
        assert_eq!(layout(""), vec![Piece::Markdown(String::new())]);
    }

    #[test]
    fn updates_draw_nothing_and_unreadable_blocks_show_as_code() {
        let update = r#"{"version":"1.0","deleteSurface":{"surfaceId":"s1"}}"#;
        assert_eq!(layout(&format!("```a2ui\n{update}\n```\n")), vec![Piece::Markdown(String::new())]);
        let bad = r#"{"version":"1.0","carousel":{}}"#;
        let pieces = layout(&format!("x\n```a2ui\n{bad}\n```\n"));
        assert!(matches!(&pieces[1], Piece::Unrendered(body) if body.contains("carousel")));
        // While it streams, an unreadable partial block is not shown as an error.
        assert_eq!(layout("x\n```a2ui\n{\"version\":\"1.0\",\"carou"), vec![Piece::Markdown("x\n".into())]);
    }

    #[test]
    fn outbound_text_round_trips_and_reads_well_in_the_transcript() {
        let action = json!({"version": "1.0", "action": {"name": "go", "userMessage": "Chose Friday", "surfaceId": "s", "sourceComponentId": "b", "timestamp": "2026-01-01T00:00:00Z", "context": {}}});
        let text = outbound("", &[action.clone()], Some(&data_model_metadata(serde_json::Map::new())));
        assert!(text.contains("```a2ui\n[{") && text.contains("```a2ui-metadata\n"));
        assert_eq!(visible_user_text(&text).as_deref(), Some("Chose Friday"));
        let Part::Block(block) = &parts(&text)[0] else { panic!() };
        assert_eq!(block.items, vec![Ok(action)]);
        assert_eq!(visible_user_text("plain message"), None);
        assert_eq!(visible_user_text("Looks good\n\n```a2ui\n[]\n```\n").as_deref(), Some("Looks good"));
        let error = json!({"version": "1.0", "error": {"code": "VALIDATION_FAILED"}});
        assert_eq!(visible_user_text(&outbound("", &[error], None)).as_deref(), Some("Reported a UI problem to the agent"));
    }

    #[test]
    fn capabilities_name_the_basic_catalog_only() {
        assert_eq!(capabilities()["a2uiRendererCapabilities"]["1.0"]["supportedCatalogIds"], json!([BASIC_CATALOG_ID]));
    }

    #[test]
    fn the_example_in_the_instructions_is_valid_a2ui() {
        let start = AGENT_INSTRUCTIONS.find("```a2ui\n").unwrap() + 8;
        let body = &AGENT_INSTRUCTIONS[start..AGENT_INSTRUCTIONS.rfind("\n```").unwrap()];
        let items = items(body, true);
        assert_eq!(items.len(), 1);
        let Ok(Message::CreateSurface(create)) = Message::parse(items[0].as_ref().unwrap()) else {
            panic!("the example must parse")
        };
        let mut surface = super::super::surface::Surface::new(&create.surface_id, create.catalog_id, false);
        assert!(surface.apply_components(&create.components, "/createSurface").is_empty());
        assert!(surface.resolve().root.is_some());
    }
}
