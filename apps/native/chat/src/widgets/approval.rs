//! An approval gate: Approve / Deny on the pinned card while it is open, a
//! line in the transcript, the decision after.
//!
//! Data is the `approval.requested` / `approval.resolved` payload
//! (`approvalId`, `title`, `detail`, `severity`, `decision`). Decisions go
//! through `ChatSource::decide(approvalId, "approve" | "always" | "auto" | "deny")`;
//! "always" is offered only on a tool approval that carries a rule, "auto"
//! (approve every tool call in the project from now on) on any tool approval.

use super::{detail, tone_line, AttentionCard};
use crate::registry::{ChatWidget, WidgetCx};
use crate::write::decide_key;
use autopilot_shared::actions::Command;
use autopilot_shared::chat::{ChatEntry, ChatWidgetData};
use autopilot_shared::present::Tone;
use autopilot_ui::Button;
use gpui::{prelude::*, AnyElement, App, ClickEvent, SharedString, Window};

pub const APPROVE: &str = "approve";
pub const DENY: &str = "deny";
/// Approve and remember the tool approval's rule for the project.
pub const ALWAYS_ALLOW: &str = "always";
/// Approve and switch the project to auto-approve every tool call.
pub const AUTO_APPROVE: &str = "auto";

/// The command a decision on an approval card sends. Every chat that shows
/// approval cards (a workstream's, a design review's) decides them with it;
/// `None` for a decision that is not an approval's.
pub fn approval_command(approval_id: &str, decision: &str) -> Option<Command> {
    match decision {
        APPROVE => Some(Command::resolve_approval(approval_id, true)),
        ALWAYS_ALLOW => Some(Command::always_allow(approval_id)),
        AUTO_APPROVE => Some(Command::auto_approve(approval_id)),
        DENY => Some(Command::resolve_approval(approval_id, false)),
        _ => None,
    }
}

pub struct Approval;

impl Approval {
    fn button(
        ctx: &WidgetCx,
        approval: &str,
        decision: &'static str,
        label: impl Into<SharedString>,
    ) -> Button {
        let label = label.into();
        let key = decide_key(approval, decision);
        let decide = ctx.actions.decide.clone();
        let target = approval.to_owned();
        Button::new(SharedString::from(format!("{key}:{decision}")), label)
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
        let data = entry.widget_data();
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
        let labels = data.approval_labels();
        let detail_text = match (data.text("detail"), data.always_asks()) {
            (text, true) if !text.is_empty() => {
                format!("{text}\n\nAlways asks · auto-approve does not apply")
            }
            (text, _) => text,
        };
        let card = AttentionCard::new("approval", title(&data))
            .detail(detail_text)
            .urgent(data.text("severity") == "urgent")
            .action(Self::button(ctx, &approval, APPROVE, labels.approve).primary());
        let card = match data.always_allow_label() {
            Some(rule) => card.action(Self::button(
                ctx,
                &approval,
                ALWAYS_ALLOW,
                format!("Always allow {rule}"),
            )),
            None => card,
        };
        let card = if data.offers_auto_approve() {
            card.action(Self::button(
                ctx,
                &approval,
                AUTO_APPROVE,
                "Auto-approve all",
            ))
        } else {
            card
        };
        match labels.decline {
            Some(decline) => card.action(Self::button(ctx, &approval, DENY, decline).danger()),
            None => card,
        }
        .into_any_element()
    }
}

fn title(data: &ChatWidgetData) -> String {
    match data.text("title") {
        title if title.is_empty() => "Approval requested".to_owned(),
        title => title,
    }
}
