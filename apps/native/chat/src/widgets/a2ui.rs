//! A2UI widgets inside an agent's answer (see `autopilot_shared::chat::a2ui`).
//!
//! Each widget is its own view, kept by [`A2uiStore`] under the entry and
//! block it came from so typing and choosing survive the transcript being
//! rebuilt. Activating one sends the user's input back through
//! [`ChatActions::reply`](crate::registry::ChatActions) and does nothing else.

use autopilot_shared::chat::a2ui::{A2uiWidget, Card, Choice, FieldKind, Form};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Field, Select, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, FontWeight, IntoElement,
    SharedString, Window,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Send text as the user's message.
pub type Reply = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// The widget views of one chat, by `entry key#block`.
#[derive(Clone, Default)]
pub struct A2uiStore(Rc<RefCell<HashMap<String, Entity<A2uiView>>>>);

impl A2uiStore {
    /// The view for `key`, made on first use.
    pub fn view(
        &self,
        key: &str,
        widget: &A2uiWidget,
        reply: &Reply,
        cx: &mut App,
    ) -> Entity<A2uiView> {
        let mut views = self.0.borrow_mut();
        if let Some(view) = views.get(key) {
            return view.clone();
        }
        let view = cx.new(|cx| A2uiView::new(widget.clone(), reply.clone(), cx));
        views.insert(key.to_owned(), view.clone());
        view
    }
}

pub struct A2uiView {
    widget: A2uiWidget,
    reply: Reply,
    /// The chosen option (choice) or form select values live here.
    selected: Option<usize>,
    values: Vec<String>,
    inputs: Vec<Option<Entity<TextInput>>>,
    /// What was sent, once it was.
    sent: Option<String>,
}

impl A2uiView {
    fn new(widget: A2uiWidget, reply: Reply, cx: &mut Context<Self>) -> Self {
        let mut inputs = Vec::new();
        let mut values = Vec::new();
        if let A2uiWidget::Form(form) = &widget {
            for field in &form.fields {
                values.push(String::new());
                inputs.push(match field.kind {
                    FieldKind::Select => None,
                    kind => {
                        let placeholder = field.placeholder.clone();
                        let input = cx.new(|cx| {
                            let input = TextInput::new(placeholder, cx);
                            if kind == FieldKind::Textarea {
                                input.multiline(4).min_rows(3)
                            } else {
                                input
                            }
                        });
                        cx.observe(&input, |_, _, cx| cx.notify()).detach();
                        Some(input)
                    }
                });
            }
        }
        Self {
            widget,
            reply,
            selected: None,
            values,
            inputs,
            sent: None,
        }
    }

    fn send(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = text.filter(|_| self.sent.is_none()) else {
            return;
        };
        (self.reply)(text.clone(), window, cx);
        self.sent = Some(text);
        cx.notify();
    }

    /// The form's values, with typed text read from its fields.
    fn form_values(&self, cx: &App) -> Vec<String> {
        self.values
            .iter()
            .zip(&self.inputs)
            .map(|(value, input)| match input {
                Some(input) => input.read(cx).text().to_owned(),
                None => value.clone(),
            })
            .collect()
    }

    fn choice(&self, choice: &Choice, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let locked = self.sent.is_some();
        let mut rows: Vec<AnyElement> = choice
            .options
            .iter()
            .enumerate()
            .map(|(ix, option)| {
                let on = self.selected == Some(ix);
                div()
                    .id(SharedString::from(format!("a2ui-opt-{ix}")))
                    .flex()
                    .gap(px(8.))
                    .items_start()
                    .when(!locked, |el| el.cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.sent.is_none() {
                            this.selected = Some(ix);
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .text_color(color(if on { base.accent } else { base.faint }))
                            .child(if on { "◉" } else { "○" }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_color(color(base.text)).child(option.label.clone()))
                            .when(!option.detail.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(text::small())
                                        .text_color(color(base.dim))
                                        .child(option.detail.clone()),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect();
        let label = self.widget.submit_label().to_owned();
        let reply = self.selected.and_then(|ix| choice.reply(ix));
        rows.push(
            div()
                .flex()
                .child(
                    Button::new("a2ui-submit", label)
                        .primary()
                        .disabled(reply.is_none() || locked)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.send(reply.clone(), window, cx)
                        })),
                )
                .into_any_element(),
        );
        rows
    }

    fn card(&self, card: &Card, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let locked = self.sent.is_some();
        let mut out = Vec::new();
        if !card.body.is_empty() {
            out.push(
                div()
                    .text_color(color(base.dim))
                    .child(card.body.clone())
                    .into_any_element(),
            );
        }
        let buttons = card.actions.iter().enumerate().map(|(ix, action)| {
            let reply = card.reply(ix);
            let button = Button::new(SharedString::from(format!("a2ui-action-{ix}")), action.label.clone())
                .disabled(locked)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.send(reply.clone(), window, cx)
                }));
            if ix == 0 { button.primary() } else { button }
        });
        out.push(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(buttons)
                .into_any_element(),
        );
        out
    }

    fn form(&self, form: &Form, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let locked = self.sent.is_some();
        let values = self.form_values(cx);
        let mut out: Vec<AnyElement> = form
            .fields
            .iter()
            .enumerate()
            .map(|(ix, field)| {
                let label = if field.required {
                    field.label.clone()
                } else {
                    format!("{} (optional)", field.label)
                };
                let control = match &self.inputs[ix] {
                    Some(input) => input.clone().into_any_element(),
                    None => {
                        let chosen = field.options.iter().position(|o| *o == values[ix]);
                        Select::new(SharedString::from(format!("a2ui-select-{ix}")))
                            .options(field.options.clone())
                            .selected(chosen)
                            .placeholder("Choose…")
                            .disabled(locked)
                            .on_select({
                                let options = field.options.clone();
                                cx.listener(move |this, picked: &usize, _, cx| {
                                    if let Some(option) = options.get(*picked) {
                                        this.values[ix] = option.clone();
                                        cx.notify();
                                    }
                                })
                            })
                            .into_any_element()
                    }
                };
                Field::new(label, control).into_any_element()
            })
            .collect();
        let reply = form.reply(&values);
        out.push(
            div()
                .flex()
                .child(
                    Button::new("a2ui-submit", self.widget.submit_label().to_owned())
                        .primary()
                        .disabled(reply.is_none() || locked)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.send(reply.clone(), window, cx)
                        })),
                )
                .into_any_element(),
        );
        out
    }
}

impl Render for A2uiView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        let body = match self.widget.clone() {
            A2uiWidget::Choice(choice) => self.choice(&choice, cx),
            A2uiWidget::Card(card) => self.card(&card, cx),
            A2uiWidget::Form(form) => self.form(&form, cx),
        };
        let title = self.widget.title().to_owned();
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .rounded(theme.radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .text_size(text::control())
            .when(!title.is_empty(), |el| {
                el.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(base.text))
                        .child(title),
                )
            })
            .children(body)
            .when(self.sent.is_some(), |el| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child("Sent to the agent"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    /// Sending returns the user's text once and then locks the widget.
    #[gpui::test]
    fn a_widget_sends_once_and_locks(cx: &mut TestAppContext) {
        let sent = Rc::new(RefCell::new(Vec::<String>::new()));
        let log = sent.clone();
        let reply: Reply = Rc::new(move |text, _, _| log.borrow_mut().push(text));
        let widget = A2uiWidget::parse(
            r#"{"type":"card","title":"Scope","actions":[{"label":"Pilot"}]}"#,
        )
        .unwrap();
        let (view, cx) = cx.add_window_view(|_, cx| A2uiView::new(widget, reply, cx));
        view.update_in(cx, |view, window, cx| {
            view.send(Some("Scope: Pilot".into()), window, cx);
            view.send(Some("Scope: Pilot".into()), window, cx);
        });
        assert_eq!(*sent.borrow(), vec!["Scope: Pilot".to_owned()]);
    }
}
