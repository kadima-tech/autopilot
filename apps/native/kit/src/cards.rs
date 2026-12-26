use autopilot_chat::{decide_key, WidgetCx};
use autopilot_shared::de::text_at;
use autopilot_shared::planning::{discovery_action_line, discovery_action_packages, playbook_action_lines};
use autopilot_ui::markdown::{self, LinkHandler};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Div, FontWeight, SharedString};
use serde_json::Value;

pub fn card() -> Div {
    let theme = theme();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(12.))
        .py(px(9.))
        .rounded(theme.radius())
        .bg(color(theme.base.panel))
        .border_1()
        .border_color(color(theme.base.line))
        .text_size(text::control())
}

pub fn title(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme().base.text))
        .child(text.into())
}

pub fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(text::small())
        .text_color(color(theme().base.faint))
        .child(text.into())
}

pub fn dim(text: impl Into<SharedString>) -> Div {
    div().text_color(color(theme().base.dim)).child(text.into())
}

pub fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.))
}

/// What a proposal of the project manager does, besides its title and outcome.
pub fn proposal_details(input: &Value, key: &str, links: &LinkHandler) -> Vec<AnyElement> {
    let mut out = Vec::new();
    match text_at(input, "kind").as_str() {
        "message_workstream" => {
            let said = markdown::render(&text_at(input, "text"), &format!("action-reply-{key}"), links);
            out.push(div().flex().flex_col().gap(px(6.)).children(said).into_any_element());
        }
        "decide_discovery" => {
            out.push(hint(discovery_action_line(input)).into_any_element());
            let packages = discovery_action_packages(input).into_iter();
            let packages = packages.map(|package| div().flex().flex_col().gap(px(2.)).child(title(package.title)).child(dim(package.risk)));
            out.push(div().flex().flex_col().gap(px(4.)).children(packages).into_any_element());
        }
        "save_playbook" => out.extend(playbook_action_lines(input).into_iter().map(|line| dim(line).into_any_element())),
        "refine_note" => out.push(hint("Pending only: no ticket exists until you approve this proposal.").into_any_element()),
        "update_task" if text_at(input, "status") == "in_progress" => out.push(hint("This board update does not start a worker.").into_any_element()),
        _ => {}
    }
    out
}

pub fn prose(ctx: &WidgetCx, text: &str, id: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .line_height(px(19.))
        .text_size(text::body())
        .children(markdown::render_message(
            text,
            id,
            id,
            ctx.links,
            ctx.selection,
        ))
}

pub fn decide(ctx: &WidgetCx, target: &str, decision: &'static str, label: &str) -> Button {
    let key = decide_key(target, decision);
    let action = ctx.actions.decide.clone();
    let target = target.to_owned();
    Button::new(
        SharedString::from(format!("{key}:{label}")),
        label.to_owned(),
    )
    .pending(ctx.write.is_pending(&key))
    .disabled(ctx.write.busy())
    .on_click(move |_: &ClickEvent, window, cx| action(&target, decision, window, cx))
}

pub fn buttons(items: Vec<AnyElement>) -> Div {
    div().flex().flex_wrap().gap(px(6.)).children(items)
}

pub fn tone_badge(label: &str, tone: &str) -> AnyElement {
    let base = theme().base;
    let fg = match tone {
        "attention" => base.amber,
        "good" => base.green,
        _ => base.accent,
    };
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(color(base.panel_3))
        .text_size(text::small())
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(fg))
        .child(label.to_owned())
        .into_any_element()
}
