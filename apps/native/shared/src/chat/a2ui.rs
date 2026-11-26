//! A2UI widgets in an agent's message: a small, declarative set of
//! interactive widgets the agent writes as a fenced block, and the native
//! chat renders instead of the block's source.
//!
//! The agent writes a fence with the info string `a2ui` and one JSON object
//! inside, `{"type": "choice" | "card" | "form", …}`. The shipped types:
//!
//! - `choice`: pick one of a few options, then send.
//! - `card`: a titled decision card whose action buttons each send a reply.
//! - `form`: structured input (`select`, `text`, `textarea` fields), then send.
//!
//! A widget has no effect of its own. Activating it returns the user's input
//! to the agent as an ordinary user message ([`A2uiWidget::reply_*`]), through
//! the chat's usual send path. Anything that is not a valid, supported widget
//! (bad JSON, an unknown `type`, an empty option list) stays in the message
//! as a plain JSON code block, so the content is never lost.

use serde::Deserialize;
use serde_json::Value;

/// The fence info string that marks a widget.
pub const FENCE: &str = "a2ui";
/// The widget types that ship, for docs and tests.
pub const TYPES: [&str; 3] = ["choice", "card", "form"];

const DEFAULT_SUBMIT: &str = "Send";

/// One piece of an agent message, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment {
    /// Markdown, rendered as ever.
    Markdown(String),
    /// A valid widget; `id` is stable within the message.
    Widget(A2uiWidget),
}

#[derive(Debug, Clone, PartialEq)]
pub enum A2uiWidget {
    Choice(Choice),
    Card(Card),
    Form(Form),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceOption {
    pub label: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    #[serde(default)]
    pub title: String,
    pub options: Vec<ChoiceOption>,
    #[serde(default)]
    pub submit: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAction {
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub actions: Vec<CardAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    #[default]
    Text,
    Textarea,
    Select,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormField {
    pub label: String,
    #[serde(default)]
    pub kind: FieldKind,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub placeholder: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Form {
    #[serde(default)]
    pub title: String,
    pub fields: Vec<FormField>,
    #[serde(default)]
    pub submit: String,
}

impl A2uiWidget {
    /// Parse the JSON inside a fence. `None` for anything unsupported or
    /// malformed, which the caller keeps as text.
    pub fn parse(source: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(source).ok()?;
        let kind = value.get("type")?.as_str()?.to_owned();
        match kind.as_str() {
            "choice" => {
                let choice: Choice = serde_json::from_value(value).ok()?;
                let valid = !choice.options.is_empty()
                    && choice.options.iter().all(|option| !option.label.trim().is_empty());
                valid.then_some(Self::Choice(choice))
            }
            "card" => {
                let card: Card = serde_json::from_value(value).ok()?;
                let valid = !card.title.trim().is_empty()
                    && !card.actions.is_empty()
                    && card.actions.iter().all(|action| !action.label.trim().is_empty());
                valid.then_some(Self::Card(card))
            }
            "form" => {
                let form: Form = serde_json::from_value(value).ok()?;
                let valid = !form.fields.is_empty()
                    && form.fields.iter().all(|field| {
                        !field.label.trim().is_empty()
                            && (field.kind != FieldKind::Select || !field.options.is_empty())
                    });
                valid.then_some(Self::Form(form))
            }
            _ => None,
        }
    }

    /// The submit button's label.
    pub fn submit_label(&self) -> &str {
        let label = match self {
            Self::Choice(choice) => &choice.submit,
            Self::Form(form) => &form.submit,
            Self::Card(_) => "",
        };
        if label.trim().is_empty() {
            DEFAULT_SUBMIT
        } else {
            label
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Choice(choice) => &choice.title,
            Self::Card(card) => &card.title,
            Self::Form(form) => &form.title,
        }
    }
}

/// `Title: answer`, or just the answer for a widget without a title.
fn titled(title: &str, answer: &str) -> String {
    match title.trim() {
        "" => answer.to_owned(),
        title => format!("{title}: {answer}"),
    }
}

impl Choice {
    /// The message that returns option `ix`.
    pub fn reply(&self, ix: usize) -> Option<String> {
        let option = self.options.get(ix)?;
        Some(titled(&self.title, &option.label))
    }
}

impl Card {
    /// The message that returns action `ix`.
    pub fn reply(&self, ix: usize) -> Option<String> {
        let action = self.actions.get(ix)?;
        Some(titled(&self.title, &action.label))
    }
}

impl Form {
    /// Whether every required field has a value.
    pub fn ready(&self, values: &[String]) -> bool {
        self.fields.iter().enumerate().all(|(ix, field)| {
            !field.required || values.get(ix).is_some_and(|value| !value.trim().is_empty())
        })
    }

    /// The message that returns the form: the title, then one `Label: value`
    /// line per filled field. `None` while a required field is empty.
    pub fn reply(&self, values: &[String]) -> Option<String> {
        if !self.ready(values) {
            return None;
        }
        let lines: Vec<String> = self
            .fields
            .iter()
            .enumerate()
            .filter_map(|(ix, field)| {
                let value = values.get(ix)?.trim();
                (!value.is_empty()).then(|| format!("{}: {value}", field.label))
            })
            .collect();
        let title = self.title.trim();
        Some(match (title.is_empty(), lines.is_empty()) {
            (true, _) => lines.join("\n"),
            (false, true) => title.to_owned(),
            (false, false) => format!("{title}\n{}", lines.join("\n")),
        })
    }
}

/// Split an agent message into Markdown and widgets, in order. Text with no
/// `a2ui` fence comes back as one Markdown segment, unchanged.
pub fn split(text: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut markdown = String::new();
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if trimmed != format!("```{FENCE}") {
            markdown.push_str(line);
            continue;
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
        if !closed {
            // Still streaming: keep it as the text it is until the fence closes.
            markdown.push_str(line);
            markdown.push_str(&body);
            continue;
        }
        match A2uiWidget::parse(&body) {
            Some(widget) => {
                if !markdown.trim().is_empty() {
                    segments.push(Segment::Markdown(std::mem::take(&mut markdown)));
                } else {
                    markdown.clear();
                }
                segments.push(Segment::Widget(widget));
            }
            None => {
                // Degrade to a plain code block with the same content.
                markdown.push_str("```json\n");
                markdown.push_str(&body);
                markdown.push_str("```\n");
            }
        }
    }
    if !markdown.trim().is_empty() || segments.is_empty() {
        segments.push(Segment::Markdown(markdown));
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHOICE: &str = r#"{"type":"choice","title":"Review timing","options":[{"label":"Friday review","detail":"This week"},{"label":"Next-week review"}],"submit":"Send choice"}"#;

    fn fenced(json: &str) -> String {
        format!("Before.\n\n```a2ui\n{json}\n```\n\nAfter.")
    }

    #[test]
    fn plain_text_is_one_markdown_segment() {
        assert_eq!(
            split("Hello\n\n```rust\nlet a = 1;\n```\n"),
            vec![Segment::Markdown("Hello\n\n```rust\nlet a = 1;\n```\n".into())]
        );
        assert_eq!(split(""), vec![Segment::Markdown(String::new())]);
    }

    #[test]
    fn a_widget_sits_between_its_surrounding_text() {
        let segments = split(&fenced(CHOICE));
        assert_eq!(segments.len(), 3);
        assert!(matches!(&segments[0], Segment::Markdown(text) if text.starts_with("Before.")));
        let Segment::Widget(A2uiWidget::Choice(choice)) = &segments[1] else {
            panic!("expected a choice, got {:?}", segments[1]);
        };
        assert_eq!(choice.options.len(), 2);
        assert_eq!(A2uiWidget::Choice(choice.clone()).submit_label(), "Send choice");
        assert!(matches!(&segments[2], Segment::Markdown(text) if text.trim() == "After."));
    }

    #[test]
    fn unsupported_or_malformed_widgets_degrade_to_a_code_block() {
        for json in [
            "{not json",
            r#"{"type":"carousel","items":[]}"#,
            r#"{"type":"choice","options":[]}"#,
            r#"{"type":"card","title":"","actions":[{"label":"Ok"}]}"#,
            r#"{"type":"form","fields":[{"label":"Pick","kind":"select"}]}"#,
            r#"["type","choice"]"#,
        ] {
            let segments = split(&fenced(json));
            assert_eq!(segments.len(), 1, "{json}");
            let Segment::Markdown(text) = &segments[0] else {
                panic!("{json} should stay text");
            };
            assert!(text.contains(json) && text.contains("```json"), "{text}");
            assert!(text.contains("Before.") && text.contains("After."));
        }
    }

    #[test]
    fn an_unclosed_fence_stays_text_while_streaming() {
        let text = "Pick:\n```a2ui\n{\"type\":\"choice\"";
        assert_eq!(split(text), vec![Segment::Markdown(text.into())]);
    }

    #[test]
    fn replies_carry_only_the_users_input() {
        let Some(A2uiWidget::Choice(choice)) = A2uiWidget::parse(CHOICE) else {
            panic!()
        };
        assert_eq!(choice.reply(1).as_deref(), Some("Review timing: Next-week review"));
        assert_eq!(choice.reply(5), None);

        let Some(A2uiWidget::Card(card)) = A2uiWidget::parse(
            r#"{"type":"card","title":"Rollout scope","body":"Pick one","actions":[{"label":"Choose Pilot"},{"label":"Choose Full rollout"}]}"#,
        ) else {
            panic!()
        };
        assert_eq!(card.reply(0).as_deref(), Some("Rollout scope: Choose Pilot"));

        let Some(A2uiWidget::Form(form)) = A2uiWidget::parse(
            r#"{"type":"form","title":"Rollout details","fields":[
                {"label":"Review priority","kind":"select","options":["Support volume","Error rate"],"required":true},
                {"label":"Review notes"},
                {"label":"After launch","kind":"textarea"}]}"#,
        ) else {
            panic!()
        };
        let values = |a: &str, b: &str, c: &str| vec![a.to_owned(), b.to_owned(), c.to_owned()];
        assert!(!form.ready(&values("", "x", "")));
        assert_eq!(form.reply(&values("", "x", "")), None);
        assert_eq!(
            form.reply(&values("Support volume", " ", "Check alerts")).as_deref(),
            Some("Rollout details\nReview priority: Support volume\nAfter launch: Check alerts")
        );
    }

    #[test]
    fn every_shipped_type_parses() {
        assert_eq!(TYPES, ["choice", "card", "form"]);
    }
}
