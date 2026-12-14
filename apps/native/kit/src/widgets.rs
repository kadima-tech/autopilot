use autopilot_chat::widgets::{builtins, detail, tone_line, AttentionCard};
use autopilot_chat::{decide_key, ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::needs_action::{Action, Variant};
use autopilot_shared::present::Tone;
use autopilot_ui::markdown;
use autopilot_ui::Button;
use gpui::{div, prelude::*, AnyElement, App, ClickEvent, SharedString, Window};

pub const RETRY: &str = "retry";
pub const DISCARD_UNPUSHED: &str = "discard";
pub const PUSH_UNPUSHED: &str = "push";
pub const ATTENTION: &str = "attention";
pub const PROCEED_ANYWAY: &str = "proceed_anyway";

pub fn workstream() -> WidgetRegistry {
    builtins().with(Change).with(Attention)
}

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
        let label = data.text("variant");
        let card = AttentionCard::new(if label.is_empty() { kind.clone() } else { label }, title.clone())
            .detail(data.text("detail"))
            .urgent(data.text("severity") == "urgent");
        let variant = Variant::from_key(&data.text("variantKey")).unwrap_or(Variant::OpenQuestion);
        let task = data.text("taskId");
        let mut card = card;
        let mut offered = false;
        for offer in variant.actions() {
            let button = match offer {
                Action::Retry if action == RETRY && !run.is_empty() && ctx.is_open(&run) => {
                    let key = decide_key(&run, RETRY);
                    let decide = ctx.actions.decide.clone();
                    let run = run.clone();
                    Some(
                        Button::new(SharedString::from(format!("retry:{id}")), Action::Retry.label())
                            .pending(ctx.write.is_pending(&key))
                            .disabled(ctx.write.busy())
                            .on_click(move |_: &ClickEvent, window, cx| decide(&run, RETRY, window, cx)),
                    )
                }
                Action::ProceedAnyway if !task.is_empty() && ctx.is_open(&task) => {
                    Some(workstream_decision(ctx, &id, &task, PROCEED_ANYWAY, Action::ProceedAnyway.label()).primary())
                }
                _ => None,
            };
            if let Some(button) = button {
                card = card.action(button);
                offered = true;
            }
        }
        if action == PUSH_UNPUSHED && ctx.is_open(&workstream) {
            card = card
                .action(workstream_decision(ctx, &id, &workstream, PUSH_UNPUSHED, "Try the push again").primary())
                .action(workstream_decision(ctx, &id, &workstream, DISCARD_UNPUSHED, "Discard the unpushed commits"));
            offered = true;
        } else if action == DISCARD_UNPUSHED && ctx.is_open(&workstream) {
            card = card.action(workstream_decision(ctx, &id, &workstream, DISCARD_UNPUSHED, "Discard the unpushed commits"));
            offered = true;
        }
        if action == "answer" || kind == "clarification" {
            let answer = ctx.actions.answer.clone();
            card = card.action(
                Button::new(SharedString::from(format!("answer:{id}")), Action::Answer.label())
                    .primary()
                    .on_click(move |_: &ClickEvent, window, cx| answer(&title, window, cx)),
            );
            offered = true;
        }
        let card = if offered {
            card
        } else {
            card.action(tone_line(Tone::Faint).child(format!("{action} in web")))
        };
        card.into_any_element()
    }
}

fn workstream_decision(ctx: &WidgetCx, id: &str, workstream: &str, decision: &'static str, label: &'static str) -> Button {
    let key = decide_key(workstream, decision);
    let decide = ctx.actions.decide.clone();
    let workstream = workstream.to_owned();
    Button::new(SharedString::from(format!("{decision}:{id}")), label)
        .pending(ctx.write.is_pending(&key))
        .disabled(ctx.write.busy())
        .on_click(move |_: &ClickEvent, window, cx| decide(&workstream, decision, window, cx))
}
