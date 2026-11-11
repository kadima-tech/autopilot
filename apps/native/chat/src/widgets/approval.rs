//! An approval gate: Approve / Deny on the pinned card while it is open, a
//! line in the transcript, the decision after.
//!
//! Data is the `approval.requested` / `approval.resolved` payload
//! (`approvalId`, `title`, `detail`, `severity`, `decision`). Decisions go
//! through `ChatSource::decide(approvalId, "approve" | "deny")`.

use super::{detail, tone_line, AttentionCard};
use crate::registry::{ChatWidget, WidgetCx};
use crate::write::decide_key;
use autopilot_shared::chat::{ChatEntry, ChatWidgetData};
use autopilot_shared::present::Tone;
use autopilot_ui::Button;
use gpui::{prelude::*, AnyElement, App, ClickEvent, SharedString, Window};

pub const APPROVE: &str = "approve";
pub const DENY: &str = "deny";

pub struct Approval;

impl Approval {
    fn button(
        ctx: &WidgetCx,
        approval: &str,
        decision: &'static str,
        label: &'static str,
    ) -> Button {
        let key = decide_key(approval, decision);
        let decide = ctx.actions.decide.clone();
        let target = approval.to_owned();
        Button::new(SharedString::from(format!("{key}:{label}")), label)
            .pending(ctx.write.is_pending(&key))
            .disabled(ctx.write.busy())
            .on_click(move |_: &ClickEvent, window, cx| decide(&target, decision, window, cx))
    }
}

impl ChatWidget for Approval {
    fn kind(&self) -> &'static str {
        "approval"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget.clone().unwrap_or_default();
        if entry.event_type.as_deref() == Some("approval.resolved") {
            return tone_line(Tone::Normal)
                .child(format!("Approval {}", data.text("decision")))
                .into_any_element();
        }
        let approval = data.text("approvalId");
        if approval.is_empty() || !ctx.is_open(&approval) || !ctx.pinned {
            let waiting = !approval.is_empty() && ctx.is_open(&approval);
            return tone_line(Tone::Amber)
                .child(title(&data))
                .when(waiting, |el| el.child(detail("waiting for your decision")))
                .into_any_element();
        }
        AttentionCard::new("approval", title(&data))
            .detail(data.text("detail"))
            .urgent(data.text("severity") == "urgent")
            .action(Self::button(ctx, &approval, APPROVE, "Approve").primary())
            .action(Self::button(ctx, &approval, DENY, "Deny").danger())
            .into_any_element()
    }
}

fn title(data: &ChatWidgetData) -> String {
    match data.text("title") {
        title if title.is_empty() => "Approval requested".to_owned(),
        title => title,
    }
}
