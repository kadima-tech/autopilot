//! An approval gate: Approve / Deny on the pinned card while it is open, a
//! line in the transcript, the decision after.
//!
//! Data is the `approval.requested` / `approval.resolved` payload
//! (`approvalId`, `title`, `detail`, `severity`, `decision`). Decisions go
//! through `ChatSource::decide(approvalId, "approve" | "always" | "auto" | "deny")`;
//! "always" is offered only on a tool approval that carries a rule, "auto"
//! (approve every tool call in the project from now on) on any tool approval.
//! An approval that asks the user something (`scope.answerLabel`, an agent's
//! access request) also takes an answer written in the composer.

use super::{detail, tone_line, AttentionCard};
use crate::registry::{ChatWidget, WidgetCx};
use crate::write::decide_key;
use autopilot_shared::actions::Command;
use autopilot_shared::chat::choice::{choose_decision, choose_label, chosen_option, ChoiceOption, DiscoveryChoice};
use autopilot_shared::chat::{approval_answer, approval_answer_question, ChatEntry, ChatWidgetData};
use autopilot_shared::investigate::{
    behavior_pill, decline_question, dont_ask_again_label, reach_at, reach_key, reach_options, InvestigationApproval,
    InvestigationDecision,
};
use autopilot_shared::present::Tone;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{code_block, Button, Pill, Select};
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, FontWeight, SharedString, Window};

pub const APPROVE: &str = "approve";
pub const DENY: &str = "deny";
/// Approve and remember the tool approval's rule for the project.
pub const ALWAYS_ALLOW: &str = "always";
/// Approve and switch the project to auto-approve every tool call.
pub const AUTO_APPROVE: &str = "auto";
/// Test selectors for an investigation card and its row of decisions.
pub const INVESTIGATION_CARD: &str = "investigation-card";
pub const INVESTIGATION_ACTIONS: &str = "investigation-actions";
/// Test selector for a discovery choice card.
pub const CHOICE_CARD: &str = "discovery-choice-card";

/// The command a decision on an approval card sends. Every chat that shows
/// approval cards (a workstream's, a design review's) decides them with it;
/// `None` for a decision that is not an approval's.
pub fn approval_command(approval_id: &str, decision: &str) -> Option<Command> {
    if let Some(number) = chosen_option(decision) {
        return Some(Command::choose_option(approval_id, number));
    }
    if let Some(answer) = approval_answer(decision) {
        return Some(Command::answer_approval(approval_id, answer));
    }
    if let Some(investigation) = InvestigationDecision::decode(decision) {
        return Some(Command::resolve_investigation(
            approval_id,
            investigation.approved,
            investigation.remember,
            investigation.reach,
            investigation.note.as_deref(),
        ));
    }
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
        decision: &str,
        label: impl Into<SharedString>,
    ) -> Button {
        let label = label.into();
        let decision = decision.to_owned();
        let key = decide_key(approval, &decision);
        let decide = ctx.actions.decide.clone();
        let target = approval.to_owned();
        Button::new(SharedString::from(format!("{key}:{decision}")), label)
            .pending(ctx.write.is_pending(&key))
            .disabled(ctx.write.busy())
            .on_click(move |_: &ClickEvent, window, cx| decide(&target, &decision, window, cx))
    }

    /// An investigation approval, beside its command (design G2): where it
    /// runs, the command, how each part was decided, the reach, and Yes /
    /// Yes, don't ask again / No, tell the agent what to do instead.
    fn investigation(ctx: &WidgetCx, approval: &str, card: InvestigationApproval) -> AnyElement {
        let base = theme().base;
        let key = reach_key(approval);
        let project_wide = ctx.is_expanded(&key);
        let reach = reach_at(usize::from(project_wide));
        let decision = |approved: bool, remember: bool| InvestigationDecision { approved, remember, reach, note: None }.encode();
        let toggle = ctx.actions.toggle.clone();
        let reach_select = Select::new(SharedString::from(format!("{key}:select")))
            .compact()
            .options(reach_options())
            .selected(Some(usize::from(project_wide)))
            .disabled(ctx.write.busy())
            .on_select(move |ix: &usize, window, cx| {
                if (*ix == 1) != project_wide {
                    toggle(&key, window, cx);
                }
            });
        let mut actions = div().flex().flex_wrap().items_center().gap(px(8.));
        if card.target_kind {
            actions = actions
                .child(Self::button(ctx, approval, &decision(true, false), card.approve_label.clone()).primary())
                .child(Self::button(ctx, approval, &decision(false, false), "Decline").danger());
        } else {
            actions = actions.child(Self::button(ctx, approval, &decision(true, false), card.approve_label.clone()).primary());
            if let Some(prefix) = &card.prefix_label {
                actions = actions.child(Self::button(ctx, approval, &decision(true, true), dont_ask_again_label(prefix)));
            }
            let answer = ctx.actions.answer.clone();
            let question = decline_question(approval);
            actions = actions.child(
                Button::new(SharedString::from(format!("{approval}:decline")), "No, tell the agent what to do instead")
                    .disabled(ctx.write.busy())
                    .on_click(move |_: &ClickEvent, window, cx| answer(&question, window, cx)),
            );
        }
        let tag = if card.target_kind { "Target" } else if card.write { "Write" } else { "Ask" };
        let body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .text_size(text::control())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(card.title.clone()))
                    .child(Pill::new("attention", tag)),
            )
            .child(div().text_size(text::small()).text_color(color(base.dim)).child(card.where_line.clone()))
            .child(if card.target_kind {
                div().child(card.subject.clone())
            } else {
                code_block(card.subject.clone()).text_size(text::small())
            })
            .children(card.facts.iter().map(|fact| div().text_size(text::small()).text_color(color(base.dim)).child(fact.clone())))
            .children(card.parts.iter().map(|part| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(color(base.line))
                    .child(Pill::new(behavior_pill(part.decision), part.decision.label()))
                    .child(div().child(part.text.clone()))
                    .child(div().text_size(text::small()).text_color(color(base.dim)).child(format!("· {}", part.reason)))
            }))
            .when(card.has_reach, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .pt(px(4.))
                        .child(div().text_size(text::small()).text_color(color(base.dim)).child("Reach"))
                        .child(reach_select),
                )
            })
            .child(actions.debug_selector(|| INVESTIGATION_ACTIONS.to_owned()));
        // The request's amber edge on the left, as the design's panel has it.
        div()
            .id(SharedString::from(format!("investigate-{approval}")))
            .debug_selector(|| INVESTIGATION_CARD.to_owned())
            .flex_1()
            .min_w_0()
            .flex()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(color(base.panel))
            .border_1()
            .border_color(color(base.line))
            .child(div().w(px(2.)).flex_none().bg(color(base.amber)))
            .child(body)
            .into_any_element()
    }
}

impl Approval {
    /// Discovery's choice of approach: every option inline with what it
    /// changes, what is left by hand, the repositories it touches and its
    /// size, a Choose button on each, and "Write your own".
    fn choice(ctx: &WidgetCx, approval: &str, choice: DiscoveryChoice) -> AnyElement {
        let base = theme().base;
        let answer = ctx.actions.answer.clone();
        let question = approval_answer_question(approval);
        let own = Button::new(SharedString::from(format!("{approval}:own")), choice.own_label.clone())
            .disabled(ctx.write.busy())
            .on_click(move |_: &ClickEvent, window, cx| answer(&question, window, cx));
        let body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .text_size(text::control())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(choice.title.clone()))
                    .child(Pill::new("needs_action", "Needs your choice")),
            )
            .when(!choice.detail.is_empty(), |el| el.child(div().text_color(color(base.dim)).child(choice.detail.clone())))
            .when_some(choice.constraints_line(), |el, line| {
                el.child(div().text_size(text::small()).text_color(color(base.amber)).child(line))
            })
            .children(choice.options.iter().map(|option| Self::option(ctx, approval, option)))
            .child(div().flex().items_center().gap(px(8.)).pt(px(2.)).child(own).child(
                div().text_size(text::small()).text_color(color(base.dim)).child("Describe another approach; the agent continues with it."),
            ));
        div()
            .id(SharedString::from(format!("choice-{approval}")))
            .debug_selector(|| CHOICE_CARD.to_owned())
            .flex_1()
            .min_w_0()
            .flex()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(color(base.panel))
            .border_1()
            .border_color(color(base.line))
            .child(div().w(px(2.)).flex_none().bg(color(base.amber)))
            .child(body)
            .into_any_element()
    }

    /// One option with the card's Choose button.
    fn option(ctx: &WidgetCx, approval: &str, option: &ChoiceOption) -> AnyElement {
        choice_option(option, Self::button(ctx, approval, &choose_decision(option.number), choose_label(option)))
    }
}

/// One of discovery's approaches: its title, size and tags, the facts, and
/// the button that chooses it (primary unless it breaks a constraint). The
/// workstream's choice card and the ticket page draw options with it.
pub fn choice_option(option: &ChoiceOption, choose: Button) -> AnyElement {
    let base = theme().base;
    let choose = if option.breaks.is_some() { choose } else { choose.primary() };
    div()
        .flex()
        .gap(px(10.))
        .p(px(10.))
        .rounded(px(5.))
        .border_1()
        .border_color(color(base.line))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{}. {}", option.number, option.title)))
                        .child(Pill::new("backlog", option.size.clone()))
                        .children(option.tags().into_iter().map(|(status, label)| Pill::new(status, label))),
                )
                .children(option.facts().into_iter().map(|fact| {
                    div().text_size(text::small()).text_color(color(base.dim)).child(fact.to_owned())
                }))
                .when_some(option.breaks.clone(), |el, breaks| {
                    el.child(div().text_size(text::small()).text_color(color(base.red)).child(breaks))
                }),
        )
        .child(div().flex_none().child(choose))
        .into_any_element()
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
        if let Some(card) = InvestigationApproval::from_data(&data) {
            return Self::investigation(ctx, &approval, card);
        }
        if let Some(choice) = DiscoveryChoice::from_data(&data) {
            return Self::choice(ctx, &approval, choice);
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
            .full_detail(data.shows_full_detail())
            .urgent(data.text("severity") == "urgent")
            .action(Self::button(ctx, &approval, APPROVE, labels.approve).primary());
        let card = match data.approval_answer_label() {
            Some(label) => {
                let answer = ctx.actions.answer.clone();
                let question = approval_answer_question(&approval);
                card.action(
                    Button::new(SharedString::from(format!("{approval}:answer")), label)
                        .disabled(ctx.write.busy())
                        .on_click(move |_: &ClickEvent, window, cx| answer(&question, window, cx)),
                )
            }
            None => card,
        };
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
