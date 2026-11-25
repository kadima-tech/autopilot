//! The Planning screen's tabs besides the conversation (History,
//! Breakouts, Board, Plan; Notes is `note.rs`). Each reads the
//! same endpoint as its web counterpart.

use super::PlanningScreen;
use autopilot_kit::cards::{self, hint, title};
use autopilot_kit::screen::{section_head, tab_body};
use autopilot_shared::planning::{history_entry, PlanningTab};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{markdown, Button, EmptyNote};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, SharedString};

pub(super) fn note(text_: impl Into<SharedString>) -> AnyElement {
    EmptyNote::new(text_).into_any_element()
}

impl PlanningScreen {
    pub(super) fn render_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = tab_body("planning-history");
        if self.chat.is_none() {
            return body
                .child(note("Open a conversation to see its history."))
                .into_any_element();
        }
        let now = now_seconds();
        let tasks: Vec<(String, String)> = self
            .tasks
            .value
            .iter()
            .flatten()
            .map(|task| (task.id.clone(), task.title.clone()))
            .collect();
        let mut controls = Vec::new();
        if self.history_before.is_some() {
            controls.push(
                Button::new("history-latest", "Back to latest")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.history_before = None;
                        this.load_history(cx);
                    }))
                    .into_any_element(),
            );
        }
        if let Some(detail) = &self.history.value {
            if detail.has_more_events {
                let first = detail.events.first().map(|e| e.seq);
                controls.push(
                    Button::new("history-earlier", "Earlier history")
                        .pending(self.history.loading)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.history_before = first;
                            this.load_history(cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        if !controls.is_empty() {
            body = body.child(div().flex().gap(px(6.)).children(controls));
        }
        let Some(detail) = &self.history.value else {
            return body
                .child(note(match &self.history.error {
                    Some(error) => format!("Could not load the history: {error}"),
                    None => "Loading history…".to_owned(),
                }))
                .into_any_element();
        };
        let entries: Vec<AnyElement> = detail
            .events
            .iter()
            .filter_map(|event| {
                let entry = history_entry(event, &detail.actions, &tasks)?;
                Some(
                    div()
                        .flex()
                        .gap(px(12.))
                        .py(px(6.))
                        .border_b_1()
                        .border_color(color(theme().base.line_soft))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(title(entry.title))
                                .when(!entry.description.is_empty(), |el| {
                                    el.child(cards::dim(entry.description))
                                }),
                        )
                        .child(hint(relative_time(&event.created_at, now)))
                        .into_any_element(),
                )
            })
            .collect();
        if entries.is_empty() {
            body = body.child(note(
                "The PM’s decisions, plan updates and project changes will appear here.",
            ));
        }
        body.children(entries)
            .when_some(self.history.error.clone(), |el, error| {
                el.child(hint(format!("Could not refresh the history: {error}")))
            })
            .into_any_element()
    }

    pub(super) fn render_plan(&self, cx: &mut Context<Self>) -> AnyElement {
        let plan = self.overview.as_ref().and_then(|o| o.plan.clone());
        let now = now_seconds();
        tab_body("planning-plan")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head("Current plan", None))
                    .child(div().flex_1())
                    .when_some(plan.as_ref(), |el, plan| {
                        el.child(hint(format!(
                            "Updated {}",
                            relative_time(&plan.updated_at, now)
                        )))
                    }),
            )
            .child(match plan.filter(|p| !p.body.trim().is_empty()) {
                Some(plan) => div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .line_height(px(19.))
                    .text_size(text::body())
                    .children(markdown::render(&plan.body, "planning-plan", &self.links))
                    .into_any_element(),
                None => cards::dim(
                    "Discuss the project’s goals and priorities with the PM to build a shared plan. It will stay up to date here as you decide what comes next.",
                )
                .into_any_element(),
            })
            .when(self.chat.is_some(), |el| {
                el.child(
                    div().flex().pt(px(4.)).child(
                        Button::new("plan-discuss", "Discuss in Conversation").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.set_tab(PlanningTab::Conversation, cx)
                            }),
                        ),
                    ),
                )
            })
            .into_any_element()
    }
}
