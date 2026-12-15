use autopilot_chat::widgets::{builtins, detail, tone_line, AttentionCard};
use autopilot_chat::{decide_key, ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::ChatEntry;
use autopilot_plugin::intents;
use autopilot_shared::needs_action::Action;
use autopilot_ui::markdown::WorkstreamTarget;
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
        let label = data.text("variant");
        let mut card = AttentionCard::new(if label.is_empty() { kind.clone() } else { label }, title.clone())
            .detail(data.text("detail"))
            .urgent(data.text("severity") == "urgent");
        let wait = Wait {
            id: id.clone(),
            run: data.text("runId"),
            workstream: data.text("workstreamId"),
            task: data.text("taskId"),
            action,
            title,
        };
        let offers: Vec<Action> = data
            .data
            .get("actions")
            .and_then(|actions| actions.as_array())
            .into_iter()
            .flatten()
            .filter_map(|key| key.as_str().and_then(Action::from_key))
            .collect();
        let mut offered = false;
        for (ix, offer) in offers.into_iter().enumerate() {
            if let Some(button) = wait.button(offer, ctx) {
                card = card.action(if ix == 0 { button.primary() } else { button });
                offered = true;
            }
        }
        if !offered {
            card = card.action(tone_line(Tone::Faint).child("Open the ticket to act on this"));
        }
        card.into_any_element()
    }
}

/// One pinned wait, with what each of its shared needs-action actions does in place.
struct Wait {
    id: String,
    run: String,
    workstream: String,
    task: String,
    /// The control plane's own action for the item (`retry`, `push`, `discard`, `answer`).
    action: String,
    title: String,
}

impl Wait {
    fn button(&self, offer: Action, ctx: &WidgetCx) -> Option<Button> {
        let id = SharedString::from(format!("{}:{}", offer.key(), self.id));
        let links = ctx.links.clone();
        Some(match offer {
            Action::Answer => self.answer(id, offer, ctx),
            Action::ConnectAccess if self.action == PUSH_UNPUSHED => {
                if !links.can_open_settings() {
                    return None;
                }
                Button::new(id, offer.label()).on_click(move |_: &ClickEvent, _, cx| links.open_settings(FORGE_SETTINGS, cx))
            }
            Action::ConnectAccess => self.answer(id, offer, ctx),
            Action::Choose | Action::ReviewSplit => {
                let task = self.task.clone();
                if task.is_empty() || !links.can_open_task() {
                    return None;
                }
                Button::new(id, offer.label()).on_click(move |_: &ClickEvent, _, cx| links.open_task(&task, cx))
            }
            Action::Retry if self.action == RETRY && !self.run.is_empty() && ctx.is_open(&self.run) => {
                decision(ctx, id, &self.run, RETRY, offer)
            }
            Action::Retry if self.action == PUSH_UNPUSHED && ctx.is_open(&self.workstream) => {
                decision(ctx, id, &self.workstream, PUSH_UNPUSHED, offer)
            }
            Action::Discard if ctx.is_open(&self.workstream) => decision(ctx, id, &self.workstream, DISCARD_UNPUSHED, offer),
            Action::ProceedAnyway if !self.task.is_empty() && ctx.is_open(&self.task) => {
                decision(ctx, id, &self.task, PROCEED_ANYWAY, offer)
            }
            Action::ViewLog => {
                if self.workstream.is_empty() || !links.can_open_workstream() {
                    return None;
                }
                let target = WorkstreamTarget::new(&self.workstream).tab(intents::WORKSTREAM_RUN_TAB);
                Button::new(id, offer.label()).on_click(move |_: &ClickEvent, _, cx| links.open_workstream_at(&target, cx))
            }
            _ => return None,
        })
    }

    /// The composer takes the answer; the run waiting on it continues with what the person wrote.
    fn answer(&self, id: SharedString, offer: Action, ctx: &WidgetCx) -> Button {
        let answer = ctx.actions.answer.clone();
        let title = self.title.clone();
        Button::new(id, offer.label()).on_click(move |_: &ClickEvent, window, cx| answer(&title, window, cx))
    }
}

/// The Settings section where the forge connection, and so push access, is managed.
pub const FORGE_SETTINGS: &str = "accounts";

fn decision(ctx: &WidgetCx, id: SharedString, target: &str, decision: &'static str, offer: Action) -> Button {
    let key = decide_key(target, decision);
    let decide = ctx.actions.decide.clone();
    let target = target.to_owned();
    Button::new(id, offer.label())
        .pending(ctx.write.is_pending(&key))
        .disabled(ctx.write.busy())
        .on_click(move |_: &ClickEvent, window, cx| decide(&target, decision, window, cx))
}

