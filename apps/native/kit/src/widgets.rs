//! The engineering chat's own widgets, registered on top of the chat
//! module's built-ins: pull requests and attention items.

use autopilot_chat::widgets::{builtins, detail, tone_line, AttentionCard};
use autopilot_chat::{decide_key, ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::present::Tone;
use autopilot_ui::markdown;
use autopilot_ui::Button;
use gpui::{div, prelude::*, AnyElement, App, ClickEvent, SharedString, Window};

/// The decision a failed run's retry button sends.
pub const RETRY: &str = "retry";
/// The decision that gives up the commits one computer holds unpushed.
pub const DISCARD_UNPUSHED: &str = "discard";
/// The decision that pushes commits the forge refused once more.
pub const PUSH_UNPUSHED: &str = "push";
/// The engineering widget for a pinned attention item that is not an approval.
pub const ATTENTION: &str = "attention";

/// The workstream chat's own widgets.
pub fn workstream() -> WidgetRegistry {
    builtins().with(Change).with(Attention)
}

/// `change.*`: the pull/merge request lifecycle.
struct Change;

impl ChatWidget for Change {
    fn kind(&self) -> &'static str {
        "change"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let noun = if data.text("provider") == "gitlab" {
            "merge request"
        } else {
            "pull request"
        };
        let number = data.text("number");
        let url = data.text("url");
        let label = format!("{noun} #{number}");
        let change_link = |label: String| -> AnyElement {
            if url.is_empty() || !markdown::is_openable(&url) {
                return div().child(label).into_any_element();
            }
            let links = ctx.links.clone();
            let target = url.clone();
            markdown::link(
                SharedString::from(format!("change-{}-{label}", entry.key)),
                label,
                move |_, cx| links.open_url(&target, cx),
            )
        };
        let row = match entry.event_type.as_deref() {
            Some("change.opened") => tone_line(Tone::Accent)
                .child("Opened")
                .child(change_link(label))
                .child(detail(format!(
                    "{} → {}",
                    data.text("head"),
                    data.text("base")
                ))),
            Some("change.ready") => tone_line(Tone::Accent)
                .child("Marked")
                .child(change_link(label))
                .child("ready for review"),
            Some("change.failed") => {
                let lead = if data.flag("automatic") {
                    "Could not open the pull request"
                } else {
                    "Could not update the pull request"
                };
                tone_line(Tone::Amber).child(format!("{lead}: {}", data.text("error")))
            }
            _ => tone_line(Tone::Faint).child(format!(
                "Pull request requested {}{}",
                data.text("title"),
                if data.flag("draft") { " · draft" } else { "" }
            )),
        };
        row.into_any_element()
    }
}

/// A pinned attention item that is not an approval: Retry a failed run,
/// Answer a question, or a pointer to the web for anything else.
struct Attention;

impl ChatWidget for Attention {
    fn kind(&self) -> &'static str {
        ATTENTION
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let (id, kind, action, title) = (
            data.text("id"),
            data.text("kind"),
            data.text("action"),
            data.text("title"),
        );
        let run = data.text("runId");
        let workstream = data.text("workstreamId");
        let card = AttentionCard::new(kind.clone(), title.clone())
            .detail(data.text("detail"))
            .urgent(data.text("severity") == "urgent");
        let card = if action == RETRY && !run.is_empty() && ctx.is_open(&run) {
            let key = decide_key(&run, RETRY);
            let decide = ctx.actions.decide.clone();
            card.action(
                Button::new(SharedString::from(format!("retry:{id}")), "Retry")
                    .pending(ctx.write.is_pending(&key))
                    .disabled(ctx.write.busy())
                    .on_click(move |_: &ClickEvent, window, cx| decide(&run, RETRY, window, cx)),
            )
        } else if action == PUSH_UNPUSHED && ctx.is_open(&workstream) {
            card.action(workstream_decision(ctx, &id, &workstream, PUSH_UNPUSHED, "Try the push again").primary())
                .action(workstream_decision(ctx, &id, &workstream, DISCARD_UNPUSHED, "Discard the unpushed commits"))
        } else if action == DISCARD_UNPUSHED && ctx.is_open(&workstream) {
            card.action(workstream_decision(ctx, &id, &workstream, DISCARD_UNPUSHED, "Discard the unpushed commits"))
        } else if action == "answer" || kind == "clarification" {
            let answer = ctx.actions.answer.clone();
            card.action(
                Button::new(SharedString::from(format!("answer:{id}")), "Answer")
                    .primary()
                    .on_click(move |_: &ClickEvent, window, cx| answer(&title, window, cx)),
            )
        } else {
            card.action(tone_line(Tone::Faint).child(format!("{action} in web")))
        };
        card.into_any_element()
    }
}

/// A button that sends `decision` for the workstream an attention item belongs to.
fn workstream_decision(ctx: &WidgetCx, id: &str, workstream: &str, decision: &'static str, label: &'static str) -> Button {
    let key = decide_key(workstream, decision);
    let decide = ctx.actions.decide.clone();
    let workstream = workstream.to_owned();
    Button::new(SharedString::from(format!("{decision}:{id}")), label)
        .pending(ctx.write.is_pending(&key))
        .disabled(ctx.write.busy())
        .on_click(move |_: &ClickEvent, window, cx| decide(&workstream, decision, window, cx))
}
