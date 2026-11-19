//! How a turn ended: completed (with its summary when no answer was
//! streamed, and the screenshots the run published), failed, stalled, paused on a
//! usage limit, interrupted and resuming, resumed, continued or cancelled.

use super::images::gallery;
use super::{detail, tone_line};
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::images::image_outputs;
use autopilot_shared::present::{plural, summary_line, Tone};
use gpui::{div, prelude::*, AnyElement, App, Window};

pub struct RunStatus;

impl ChatWidget for RunStatus {
    fn kind(&self) -> &'static str {
        "run.status"
    }

    fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let data = entry.widget_data();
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
                let shots = image_outputs(data.data.get("payload").and_then(|p| p.get("images")));
                let line = tone_line(Tone::Green)
                    .child("Run completed")
                    .when(!data.flag("hasAnswer") && !summary.is_empty(), |el| {
                        el.child(detail(summary_line(&summary)))
                    })
                    .when(!shots.is_empty(), |el| {
                        el.child(detail(format!(
                            "{} screenshot{}",
                            shots.len(),
                            plural(shots.len())
                        )))
                    });
                if shots.is_empty() {
                    line
                } else {
                    return div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(line)
                        .child(gallery(&entry.key, &shots, false, ctx, cx))
                        .into_any_element();
                }
            }
            "failed" => tone_line(Tone::Red).child(match data.text("error") {
                error if error.is_empty() => "Run failed".to_owned(),
                error => error,
            }),
            "stalled" => tone_line(Tone::Amber).child(format!("Stalled: {}", data.text("reason"))),
            "recovering" => {
                tone_line(Tone::Amber).child(with_reason("Interrupted · resuming automatically", data.text("reason")))
            }
            "resumed" => tone_line(Tone::Green).child(with_reason("Resumed", data.text("reason"))),
            "paused" => tone_line(Tone::Amber).child(with_reason("Paused", data.text("reason"))),
            "continued" => {
                tone_line(Tone::Faint).child(with_reason("Continued", data.text("reason")))
            }
            "cancelled" => {
                tone_line(Tone::Faint).child(with_reason("Cancelled", data.text("reason")))
            }
            other => tone_line(Tone::Faint).child(format!("Run {other}")),
        };
        row.into_any_element()
    }
}
