//! How a turn ended: completed (with its summary when no answer was
//! streamed), failed, stalled or cancelled.

use super::{detail, tone_line};
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::present::{summary_line, Tone};
use gpui::{prelude::*, AnyElement, App, Window};

pub struct RunStatus;

impl ChatWidget for RunStatus {
    fn kind(&self) -> &'static str {
        "run.status"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget.clone().unwrap_or_default();
        let payload = |key: &str| {
            data.data
                .get("payload")
                .and_then(|payload| payload.get(key))
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        let with_reason = |lead: &str, reason: String| {
            if reason.is_empty() {
                lead.to_owned()
            } else {
                format!("{lead} · {reason}")
            }
        };
        let row = match data.text("status").as_str() {
            "completed" => {
                let summary = payload("summary");
                tone_line(Tone::Green)
                    .child("Run completed")
                    .when(!data.flag("hasAnswer") && !summary.is_empty(), |el| {
                        el.child(detail(summary_line(&summary)))
                    })
            }
            "failed" => tone_line(Tone::Red).child(match data.text("error") {
                error if error.is_empty() => "Run failed".to_owned(),
                error => error,
            }),
            "stalled" => tone_line(Tone::Amber).child(format!("Stalled: {}", data.text("reason"))),
            "cancelled" => {
                tone_line(Tone::Faint).child(with_reason("Cancelled", data.text("reason")))
            }
            other => tone_line(Tone::Faint).child(format!("Run {other}")),
        };
        row.into_any_element()
    }
}
