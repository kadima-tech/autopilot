//! The one composer: a multi-line field, Stop / Send now / Send (or Queue)
//! as the spec and phase allow, the outcome of the last write and the key
//! hint. It knows nothing about which chat it is in.

use crate::keymap::{Phase, Rules, SendMode};
use crate::source::HarnessChoice;
use crate::write::WriteState;
use autopilot_ui::attachments::{ATTACH_LABEL, DROP_HINT};
use autopilot_ui::prelude::*;
use autopilot_ui::text_input::Paste;
use autopilot_ui::theme::{color, text, theme, translucent};
use autopilot_ui::{Button, Segmented, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Entity, ExternalPaths, SharedString, Window,
};
use std::path::PathBuf;
use std::rc::Rc;

type Submit = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type Stop = Rc<dyn Fn(&mut Window, &mut App)>;
type Pick = Rc<dyn Fn(String, &mut Window, &mut App)>;
type DropFiles = Rc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App)>;
type TakePaste = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

const DROP_GROUP: &str = "chat-composer-drop";

/// The composer's images, where the spec takes them: the strip and refusal
/// the chat renders, and what Attach, a drop and a paste do. `on_paste`
/// returns whether the clipboard held images (and so took the paste).
pub struct ComposerImages {
    pub strip: Option<AnyElement>,
    pub error: Option<AnyElement>,
    pub on_pick: Stop,
    pub on_drop: DropFiles,
    pub on_paste: TakePaste,
}

pub const STOP_KEY: &str = "stop";

#[derive(IntoElement)]
pub struct Composer {
    input: Entity<TextInput>,
    rules: Rules,
    has_text: bool,
    pending: bool,
    sending: Option<SendMode>,
    stopping: bool,
    error: Option<SharedString>,
    note: Option<SharedString>,
    locked: SharedString,
    harness: Option<(HarnessChoice, Pick)>,
    images: Option<ComposerImages>,
    on_submit: Submit,
    on_stop: Stop,
}

impl Composer {
    pub fn new(
        input: Entity<TextInput>,
        rules: Rules,
        write: &WriteState,
        has_content: bool,
        on_submit: Submit,
        on_stop: Stop,
    ) -> Self {
        let sending = [SendMode::Send, SendMode::Interrupt]
            .into_iter()
            .find(|mode| write.is_pending(mode.key()));
        Self {
            input,
            rules,
            has_text: has_content,
            pending: write.busy(),
            sending,
            stopping: write.is_pending(STOP_KEY),
            error: write.error().map(|e| e.to_owned().into()),
            note: write.note().map(|n| n.to_owned().into()),
            locked: SharedString::default(),
            harness: None,
            images: None,
            on_submit,
            on_stop,
        }
    }

    /// What a locked chat says in place of the field.
    pub fn locked_text(mut self, text: impl Into<SharedString>) -> Self {
        self.locked = text.into();
        self
    }

    /// Attach, drop and paste images, with the strip above the field.
    pub fn images(mut self, images: Option<ComposerImages>) -> Self {
        self.images = images;
        self
    }

    /// The harness the next turn runs on, picked above the field.
    pub fn harness(
        mut self,
        choice: Option<HarnessChoice>,
        on_pick: impl Fn(String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.harness = choice.map(|choice| (choice, Rc::new(on_pick) as Pick));
        self
    }
}

fn harness_row(choice: HarnessChoice, on_pick: Pick, disabled: bool) -> impl IntoElement {
    let base = theme().base;
    let row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(text::small())
        .text_color(color(base.faint))
        .child("Harness");
    if choice.options.is_empty() {
        return row.child("Project default · no other harness is ready");
    }
    let picker = Segmented::new("chat-harness")
        .items(choice.labels())
        .selected(choice.selected_index());
    let picker = if disabled {
        picker
    } else {
        picker.on_select(move |ix, window, cx| on_pick(choice.adapter_at(*ix), window, cx))
    };
    row.child(picker)
}

impl RenderOnce for Composer {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let rules = self.rules;
        let sendable = rules.sendable(self.has_text, self.pending);
        let field = if rules.phase == Phase::Locked {
            div()
                .flex_1()
                .px(px(10.))
                .py(px(7.))
                .text_color(color(base.faint))
                .child(self.locked.clone())
                .into_any_element()
        } else {
            self.input.clone().into_any_element()
        };

        let submit = self.on_submit.clone();
        let submit_now = self.on_submit.clone();
        let stop = self.on_stop.clone();
        let images = self.images.filter(|_| rules.phase != Phase::Locked);
        let attach = images.as_ref().map(|images| {
            let pick = images.on_pick.clone();
            Button::new("chat-attach", ATTACH_LABEL)
                .on_click(move |_: &ClickEvent, window, cx| pick(window, cx))
        });
        let buttons = div()
            .flex_none()
            .flex()
            .gap(px(6.))
            .children(attach)
            .when(rules.can_stop, |el| {
                el.child(
                    Button::new("chat-stop", "Stop")
                        .danger()
                        .pending(self.stopping)
                        .pending_label("Stopping…")
                        .disabled(self.pending && !self.stopping)
                        .on_click(move |_: &ClickEvent, window, cx| stop(window, cx)),
                )
            })
            .when(rules.can_interrupt, |el| {
                el.child(
                    Button::new("chat-send-now", "Send now")
                        .pending(self.sending == Some(SendMode::Interrupt))
                        .disabled(!sendable)
                        .on_click(move |_: &ClickEvent, window, cx| submit_now(true, window, cx)),
                )
            })
            .when(
                rules.shows_primary() && rules.phase != Phase::Locked,
                |el| {
                    el.child(
                        Button::new(
                            "chat-send",
                            rules.primary_label(self.sending == Some(SendMode::Send)),
                        )
                        .primary()
                        .disabled(!sendable || (rules.phase == Phase::Running && !rules.can_queue))
                        .on_click(move |_: &ClickEvent, window, cx| submit(false, window, cx)),
                    )
                },
            );

        let status = match (&self.error, &self.note) {
            (Some(error), _) => Some(div().text_color(color(base.red)).child(error.clone())),
            (None, Some(note)) => Some(div().text_color(color(base.dim)).child(note.clone())),
            (None, None) if self.pending => Some(
                div()
                    .text_color(color(base.dim))
                    .child("Sending to the control plane…"),
            ),
            _ => None,
        };
        let hint = rules.hint();
        let harness = self
            .harness
            .filter(|_| rules.phase != Phase::Locked)
            .map(|(choice, pick)| harness_row(choice, pick, self.pending));

        let (strip, error, drop, paste) = match images {
            Some(images) => (
                images.strip,
                images.error,
                Some(images.on_drop),
                Some(images.on_paste),
            ),
            None => (None, None, None, None),
        };
        let accepts_drop = drop.is_some();
        let drop_hint = accepts_drop.then(|| {
            div()
                .invisible()
                .text_color(color(base.faint))
                .group_drag_over::<ExternalPaths>(DROP_GROUP, |style| style.visible())
                .child(DROP_HINT)
        });
        let fields = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(3.))
            .m(px(-3.))
            .rounded(px(6.))
            .border_1()
            .border_dashed()
            .border_color(gpui::transparent_black())
            .when(accepts_drop, |el| {
                el.group_drag_over::<ExternalPaths>(DROP_GROUP, move |style| {
                    style
                        .border_color(color(base.accent))
                        .bg(translucent(theme().drop_target))
                })
            })
            .children(strip)
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(field)
                    .child(buttons),
            )
            .children(error);

        div()
            .id("chat-composer")
            .group(DROP_GROUP)
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(20.))
            .py(px(10.))
            .border_t_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .when_some(drop, |el, drop| {
                el.on_drop(move |paths: &ExternalPaths, window, cx| {
                    drop(paths.paths().to_vec(), window, cx)
                })
            })
            .when_some(paste, |el, paste| {
                el.capture_action(move |_: &Paste, window, cx| {
                    if paste(window, cx) {
                        cx.stop_propagation();
                    }
                })
            })
            .children(harness)
            .child(fields)
            .when(status.is_some() || !hint.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(text::small())
                        .child(match status {
                            Some(status) => status.flex_1().min_w_0(),
                            None => div().flex_1().children(drop_hint),
                        })
                        .when(!hint.is_empty(), |el| {
                            el.child(div().flex_none().text_color(color(base.faint)).child(hint))
                        }),
                )
            })
    }
}
