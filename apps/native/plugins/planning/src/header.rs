use super::PlanningScreen;
use autopilot_kit::screen::{toolbar, ScreenEvent};
use autopilot_kit::update_pm::UPDATE_PM;
use autopilot_shared::planning::{BreakoutState, PlanningBreakout};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, EmptyNote};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, SharedString};

impl PlanningScreen {
    pub(super) fn open_breakout_record(&self) -> Option<PlanningBreakout> {
        let (conversation, _) = self.shown()?;
        self.overview
            .iter()
            .flat_map(|o| &o.breakouts)
            .find(|b| b.conversation_id == conversation.id)
            .cloned()
    }

    pub(super) fn header_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let conversation = self.shown().map(|(c, _)| c);
        let is_pm = conversation.is_none_or(|c| !c.is_breakout() && !c.is_external());

        let mut actions = Vec::new();
        if let Some(breakout) = self.open_breakout_record() {
            actions.push(
                Button::new("planning-back", "← All breakouts")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.back_to_breakouts(cx)
                    }))
                    .into_any_element(),
            );
            if BreakoutState::parse(&breakout.status) == BreakoutState::Open {
                actions.push(
                    Button::new("planning-update-pm", format!("{UPDATE_PM} →"))
                        .primary()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.show_update_pm(window, cx)))
                        .into_any_element(),
                );
            }
        } else if conversation.is_some() && is_pm {
            actions.push(
                Button::new("planning-breakout", "+ Breakout")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_breakout_dialog(window, cx)
                    }))
                    .into_any_element(),
            );
        }
        actions.extend(self.release_button(cx));
        actions
    }

    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let breakout = self.open_breakout_record();
        let deployments = self.render_deployments(cx);
        if deployments.is_none() && breakout.is_none() {
            return None;
        }
        let facts = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(deployments)
            .when_some(breakout.as_ref(), |el, b| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_size(text::control())
                        .text_color(color(theme().base.dim))
                        .child(format!("Problem: {}", b.problem))
                        .map(|el| match BreakoutState::parse(&b.status) {
                            BreakoutState::Returned => el.child(
                                div()
                                    .text_color(color(theme().base.green))
                                    .child("Findings returned to the PM thread"),
                            ),
                            BreakoutState::Closed => el.child(BreakoutState::Closed.note()),
                            BreakoutState::Open => el,
                        }),
                )
            });
        Some(toolbar(Some(facts.pb(px(8.)).into_any_element()), Vec::new()).min_h(px(0.)).into_any_element())
    }

    pub(super) fn render_no_conversation(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = if self.loading || self.overview.is_none() {
            match &self.error {
                Some(error) => format!("Could not load conversations: {error}"),
                None => "Loading conversations…".to_owned(),
            }
        } else {
            "No PM conversation in this project yet.".to_owned()
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(EmptyNote::new(text))
            .when(self.overview.is_some(), |el| {
                el.child(
                    Button::new("planning-new", "Start a PM conversation")
                        .primary()
                        .pending(self.creating)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_all_work(&self, cx: &mut Context<Self>) -> AnyElement {
        let picks = self.projects.iter().map(|(id, name)| {
            let id = id.clone();
            Button::new(SharedString::from(format!("all-work-{id}")), name.clone())
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(ScreenEvent::PickProject(id.clone()))
                }))
        });
        div()
            .id("planning-all-work")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(24.))
            .child(EmptyNote::new(if self.projects.is_empty() {
                "No projects yet. Create one from Projects to start planning."
            } else {
                "Planning works on one project at a time. Choose a project."
            }))
            .child(
                div()
                    .max_w(px(640.))
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(6.))
                    .children(picks),
            )
            .child(
                div()
                    .max_w(px(520.))
                    .text_size(text::small())
                    .text_color(color(theme().base.faint))
                    .child("The Head of Product, which supervises every project, is in Projects."),
            )
            .child(
                Button::new("all-work-head-of-product", "Open Head of Product")
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.emit(ScreenEvent::OpenSupervisor)
                    })),
            )
            .into_any_element()
    }
}
