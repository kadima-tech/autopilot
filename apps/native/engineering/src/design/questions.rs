//! The inline answer form for the questions a design turn stopped on: option
//! chips and a text field per question, pinned above the composer. Sending
//! posts one ordinary reply, so the next run receives the answers as notes.

use crate::cards::{dim, hint, row, title};
use autopilot_shared::design::questions::{
    answer_message, assumption_line, Answer, DesignQuestion, FORM_HINT, FORM_LABEL, FORM_TITLE,
    PICK_MANY, SEND_ANSWERS,
};
use autopilot_ui::text_input::InputEvent;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Chip, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter,
    SharedString, Subscription, Window,
};
use std::cell::RefCell;
use std::rc::Rc;

/// Where the screen keeps the open form, so the pinned widget can render it.
pub(super) type Slot = Rc<RefCell<Option<Entity<QuestionForm>>>>;

/// The reply the reviewer chose to send.
pub(super) struct SendAnswers(pub String);

pub(super) struct QuestionForm {
    turn_id: String,
    questions: Vec<DesignQuestion>,
    answers: Vec<Answer>,
    inputs: Vec<Option<Entity<TextInput>>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SendAnswers> for QuestionForm {}

impl QuestionForm {
    pub(super) fn new(
        turn_id: String,
        questions: Vec<DesignQuestion>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let inputs = questions
            .iter()
            .map(|question| {
                if !question.takes_text() {
                    return None;
                }
                let input = cx.new(|cx| TextInput::new(question.placeholder(), cx));
                subscriptions.push(cx.subscribe(&input, |this, _, _: &InputEvent, cx| {
                    this.send(cx)
                }));
                subscriptions.push(cx.observe(&input, |_, _, cx| cx.notify()));
                Some(input)
            })
            .collect();
        Self {
            turn_id,
            answers: vec![Answer::default(); questions.len()],
            questions,
            inputs,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn turn_id(&self) -> &str {
        &self.turn_id
    }

    /// The picks with each field's current text.
    fn answers(&self, cx: &App) -> Vec<Answer> {
        self.answers
            .iter()
            .zip(&self.inputs)
            .map(|(answer, input)| Answer {
                picked: answer.picked.clone(),
                text: input
                    .as_ref()
                    .map(|input| input.read(cx).text().to_owned())
                    .unwrap_or_default(),
            })
            .collect()
    }

    fn message(&self, cx: &App) -> Option<String> {
        answer_message(&self.questions, &self.answers(cx))
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if let Some(message) = self.message(cx) {
            cx.emit(SendAnswers(message));
        }
    }

    fn pick(&mut self, question: usize, option: usize, cx: &mut Context<Self>) {
        let multiple = self.questions.get(question).is_some_and(|q| q.multiple);
        if let Some(answer) = self.answers.get_mut(question) {
            answer.toggle(option, multiple);
            cx.notify();
        }
    }

    fn render_question(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let question = &self.questions[ix];
        let answer = &self.answers[ix];
        let chips = question.options.iter().enumerate().map(|(option, label)| {
            Chip::new(label.clone())
                .active(answer.is_picked(option))
                .on_click(
                    SharedString::from(format!("design-question-{ix}-{option}")),
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.pick(ix, option, cx)),
                )
        });
        let prompt = if self.questions.len() == 1 {
            question.prompt.clone()
        } else {
            format!("{}. {}", ix + 1, question.prompt)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_size(text::body()).child(prompt))
            .when(!question.options.is_empty(), |el| {
                el.child(row().children(chips))
                    .when(question.multiple, |el| el.child(hint(PICK_MANY)))
            })
            .children(self.inputs[ix].clone())
            .children(assumption_line(question).map(hint))
            .into_any_element()
    }
}

impl Render for QuestionForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let ready = self.message(cx).is_some();
        let questions: Vec<AnyElement> = (0..self.questions.len())
            .map(|ix| self.render_question(ix, cx))
            .collect();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(12.))
            .py(px(10.))
            .rounded(theme.radius())
            .bg(color(theme.attention.bg))
            .border_1()
            .border_color(color(theme.attention.border))
            .text_size(text::control())
            .child(
                row()
                    .child(div().text_color(color(theme.base.amber)).child(FORM_LABEL))
                    .child(title(FORM_TITLE)),
            )
            .children(questions)
            .child(
                row()
                    .child(div().flex_1().min_w_0().child(dim(FORM_HINT)))
                    .child(
                        Button::new("design-answers-send", SEND_ANSWERS)
                            .primary()
                            .disabled(!ready)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send(cx))),
                    ),
            )
    }
}
