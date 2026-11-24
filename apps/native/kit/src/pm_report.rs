//! `pm.report`, the card a project manager's report renders as. Both the
//! project manager's conversation (Planning) and the Head of Product's
//! (Projects) show it, so it is here once.

use crate::cards::{self, card, decide, hint, row, title};
use autopilot_chat::widgets::images::gallery;
use autopilot_chat::widgets::tone_line;
use autopilot_chat::{ChatWidget, WidgetCx};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::de::text_at;
use autopilot_shared::pm_report::pm_report;
use autopilot_shared::present::Tone;
use autopilot_ui::markdown;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{Pill, Tag};
use gpui::{div, prelude::*, AnyElement, App, SharedString, Window};

/// `pm.report`: what a worker's completion, failure, block or decision request
/// means, and who has to act. A terse report stays one quiet line.
pub struct Report;

impl ChatWidget for Report {
    fn kind(&self) -> &'static str {
        "pm.report"
    }

    fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let data = entry.widget_data();
        let report = pm_report(&data.data);
        let project_id = data.text("supervisorProjectId");
        let project_name = data.text("supervisorProjectName");
        let workstream_id = text_at(&data.data["report"], "workstreamId");
        let reply = data.data["supervisorSourceSeq"]
            .as_i64()
            .filter(|seq| *seq > 0 && !project_id.is_empty())
            .map(|seq| autopilot_shared::supervisor::reply_target(&project_id, seq));
        if report.terse && !report.decision_required {
            return tone_line(Tone::Faint)
                .child(report.line())
                .into_any_element();
        }
        card()
            .child(
                row()
                    .child(Tag::new("PM report"))
                    .child(Pill::new(report.pill_status(), report.pill_label()))
                    .child(div().flex_1())
                    .when(!report.workstream_title.is_empty(), |el| {
                        let title = report.workstream_title.clone();
                        if !workstream_id.is_empty() && ctx.links.can_open_workstream() {
                            let links = ctx.links.clone();
                            let id = workstream_id.clone();
                            el.child(markdown::link(
                                SharedString::from(format!("pm-workstream-{}", entry.key)),
                                title,
                                move |_, cx| links.open_workstream(&id, cx),
                            ))
                        } else {
                            el.child(hint(title))
                        }
                    }),
            )
            .when(!project_name.is_empty(), |el| {
                el.child(title(format!("{project_name} · Project manager")))
            })
            .child(title(report.happened.clone()))
            .when(!report.means.is_empty(), |el| {
                el.child(cards::dim(report.means.clone()))
            })
            // The run's screenshots, at the transcript's full gallery size;
            // each opens the chat's viewer.
            .when(!report.visuals.images.is_empty(), |el| {
                el.child(gallery(&entry.key, &report.visuals.images, false, ctx, cx))
            })
            .when_some(report.visuals.evidence.clone(), |el, evidence| {
                // A block, not a `tone_line` row: the sentence must wrap.
                el.child(
                    div()
                        .text_color(color(theme().tone(evidence.tone())))
                        .child(evidence.text),
                )
            })
            .when(!report.user_action.is_empty(), |el| {
                el.child(title(report.user_action.clone()))
            })
            .when(!report.pm_handles.is_empty(), |el| {
                el.child(hint(report.pm_handles.clone()))
            })
            .when(!report.escalated.is_empty(), |el| {
                el.child(hint(report.escalated.clone()))
            })
            .when_some(reply, |el, target| {
                el.child(decide(ctx, &target, "reply", "Reply to PM"))
            })
            .into_any_element()
    }
}
