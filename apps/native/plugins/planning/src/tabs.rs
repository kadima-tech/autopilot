//! The Planning screen's tabs besides the conversation (History,
//! Breakouts, Board, Plan; Notes is `note.rs`) and the active-work panel. Each reads the
//! same endpoint as its web counterpart.

use super::PlanningScreen;
use autopilot_kit::cards::{self, card, hint, title};
use autopilot_kit::screen::{section_head, tab_body, ScreenEvent};
use autopilot_shared::planning::{active_work, history_entry, PlanningTab};
use autopilot_shared::present::{now_seconds, relative_time, status_label};
use autopilot_ui::theme::{color, text, theme};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_ui::{markdown, Button, Count, EmptyNote, Panel, Pill, Resizable};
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

    /// The right-hand panel: the project's work in progress or waiting for a
    /// review or merge, each with a way into Engineering.
    pub(super) fn render_active_work(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let list = self
            .project
            .as_deref()
            .map(|project| active_work(&self.workstreams, project))
            .unwrap_or_default();
        let count = list.len();
        let rows: Vec<AnyElement> = list
            .into_iter()
            .map(|ws| {
                let id = ws.id.clone();
                card()
                    .flex_none()
                    .child(div().flex().child(Pill::new(
                        ws.status.clone(),
                        status_label(&ws.status).to_owned(),
                    )))
                    .child(title(ws.title.clone()))
                    .children(ws.attentions.iter().map(|attention| {
                        div()
                            .text_size(text::small())
                            .text_color(color(base.amber))
                            .child(attention.title.clone())
                    }))
                    .child(
                        div().flex().child(
                            Button::new(
                                SharedString::from(format!("open-eng-{id}")),
                                "Open Engineering ›",
                            )
                            .on_click(cx.listener(
                                move |_, _: &ClickEvent, _, cx| {
                                    cx.emit(ScreenEvent::OpenWorkstream(id.clone()))
                                },
                            )),
                        ),
                    )
                    .into_any_element()
            })
            .collect();
        let panel = Panel::new()
            .size_full()
            .border_l_1()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(color(base.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(section_head("Active work", None))
                            .child(Count::new(count)),
                    )
                    .child(hint("Running, or ready for review or merge.")),
            )
            .child(
                div()
                    .id("planning-active-work")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .when(rows.is_empty(), |el| {
                        el.child(hint(
                            "Nothing is in progress or waiting for review. Completed work is on the Board.",
                        ))
                    })
                    .children(rows),
            );
        Resizable::new(panels::PLANNING_CONTEXT, Edge::Left, panel).into_any_element()
    }
}
