//! A change to the tree in one line: `path +3 −1`, or a diff's totals.

use super::tone_line;
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::present::Tone;
use autopilot_ui::mono;
use autopilot_ui::theme::{color, theme};
use gpui::{div, prelude::*, AnyElement, App, Window};

/// Renders `diff` entries (`files`, `additions`, `deletions`) and, registered
/// with [`DiffSummary::file_changed`], `file.changed` events (`path`, …).
pub struct DiffSummary {
    kind: &'static str,
}

impl DiffSummary {
    pub fn diff() -> Self {
        Self { kind: "diff" }
    }

    pub fn file_changed() -> Self {
        Self {
            kind: "file.changed",
        }
    }
}

impl ChatWidget for DiffSummary {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget.clone().unwrap_or_default();
        let count = |key: &str| match data.text(key) {
            value if value.is_empty() => "0".to_owned(),
            value => value,
        };
        let base = theme().base;
        let label = match data.text("path") {
            path if !path.is_empty() => path,
            _ => match data.text("files") {
                files if files.is_empty() => "Changes".to_owned(),
                files if files == "1" => "1 file".to_owned(),
                files => format!("{files} files"),
            },
        };
        tone_line(Tone::Normal)
            .child(mono(label))
            .child(
                div()
                    .text_color(color(base.green))
                    .child(format!("+{}", count("additions"))),
            )
            .child(
                div()
                    .text_color(color(base.red))
                    .child(format!("−{}", count("deletions"))),
            )
            .into_any_element()
    }
}
