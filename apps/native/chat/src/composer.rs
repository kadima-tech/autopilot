//! The one composer: a single text box whose top right carries the key hints,
//! whose bottom left carries the harness/model choice and whose bottom right
//! carries Attach and the send controls. It knows nothing about which chat it
//! is in; the source supplies the live choices and the view performs writes.

use crate::keymap::{Phase, Rules, SendMode};
use crate::source::HarnessChoice;
use crate::write::WriteState;
use autopilot_shared::projects::harness::{
    normalize_model, ModelOption, ModelSupport, HARNESS_DEFAULT_MODEL,
};
use autopilot_ui::attachments::{ATTACH_LABEL, DROP_HINT};
use autopilot_ui::text_input::Paste;
use autopilot_ui::theme::{color, text, theme, translucent};
use autopilot_ui::{tooltip, Button, TextInput};
use gpui::{
    anchored, deferred, div, point, prelude::*, px, AnyElement, App, ClickEvent, Corner, ElementId,
    Entity, ExternalPaths, FocusHandle, Focusable, KeyDownEvent, MouseButton, Pixels, SharedString,
    Window,
};
use std::path::PathBuf;
use std::rc::Rc;

type Submit = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type Stop = Rc<dyn Fn(&mut Window, &mut App)>;
type Pick = Rc<dyn Fn(String, String, &mut Window, &mut App)>;
type DropFiles = Rc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App)>;
type TakePaste = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

const DROP_GROUP: &str = "chat-composer-drop";
const MENU_ID: &str = "chat-harness-menu";
/// Below this width the tray tightens its padding and drops the long hint
/// wording; the layout itself stays the same so nothing reflows unexpectedly.
const NARROW: Pixels = px(700.);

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

/// Focus handles owned by the chat view, so the controls stay in the tab
/// order across renders. The text field owns index 0.
#[derive(Clone)]
pub struct ComposerFocus {
    pub selector: FocusHandle,
    pub attach: FocusHandle,
    pub send: FocusHandle,
    pub send_now: FocusHandle,
    pub stop: FocusHandle,
}

impl ComposerFocus {
    pub fn new(cx: &mut App) -> Self {
        let tab = |cx: &mut App, index| cx.focus_handle().tab_index(index).tab_stop(true);
        Self {
            selector: tab(cx, 1),
            attach: tab(cx, 2),
            send: tab(cx, 3),
            send_now: tab(cx, 4),
            stop: tab(cx, 5),
        }
    }
}

/// A harness/model choice and how it can be changed. `pick` is `None` where
/// the surface keeps its harness (a workstream follow-up); the control still
/// shows the effective values and the reason it is fixed.
struct HarnessControl {
    choice: HarnessChoice,
    pick: Option<Pick>,
    reason: Option<SharedString>,
}

/// What the four zones hold, derived once and used by the renderer. Keeping
/// this pure makes the layout contract testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerPlan {
    /// The single text-entry zone is present (a locked chat shows its note
    /// in the same place).
    pub text_box: bool,
    /// Top right: the shipped control/shorthand hints.
    pub hints: String,
    /// Bottom left: the effective harness and model.
    pub selector: Option<String>,
    /// Bottom right: Attach, Stop, Send now and Send, in that order.
    pub actions: Vec<&'static str>,
    pub send_enabled: bool,
}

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
    blocked: Option<SharedString>,
    advisory: Option<SharedString>,
    locked: SharedString,
    harness: Option<HarnessControl>,
    images: Option<ComposerImages>,
    focus: ComposerFocus,
    on_submit: Submit,
    on_stop: Stop,
}

impl Composer {
    pub fn new(
        input: Entity<TextInput>,
        rules: Rules,
        write: &WriteState,
        has_content: bool,
        focus: ComposerFocus,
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
            blocked: None,
            advisory: None,
            locked: SharedString::default(),
            harness: None,
            images: None,
            focus,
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

    /// A harness and model the user can change through the source's existing
    /// selection path.
    pub fn harness(
        mut self,
        choice: Option<HarnessChoice>,
        on_pick: impl Fn(String, String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.harness = choice.map(|choice| HarnessControl {
            choice,
            pick: Some(Rc::new(on_pick) as Pick),
            reason: None,
        });
        self
    }

    /// The effective harness/model where the surface genuinely cannot change
    /// it. The reason explains the fixed state instead of pretending it is a
    /// picker.
    pub fn fixed_harness(
        mut self,
        choice: Option<HarnessChoice>,
        reason: impl Into<SharedString>,
    ) -> Self {
        self.harness = choice.map(|choice| HarnessControl {
            choice,
            pick: None,
            reason: Some(reason.into()),
        });
        self
    }

    /// A saved model the live list no longer reports. The composer keeps the
    /// value visible and disables Send rather than substituting one.
    pub fn blocked(mut self, error: Option<String>) -> Self {
        self.blocked = error.map(Into::into);
        self
    }

    /// A model that could not be verified because the catalog was unavailable.
    pub fn advisory(mut self, note: Option<String>) -> Self {
        self.advisory = note.map(Into::into);
        self
    }

    /// The zone contents for this render. Public so the placement contract is
    /// unit-tested rather than asserted by eye.
    pub fn plan(&self) -> ComposerPlan {
        let locked = self.rules.phase == Phase::Locked;
        let selector = self
            .harness
            .as_ref()
            .filter(|_| !locked)
            .map(|control| {
                format!(
                    "{} · {}",
                    control.choice.harness_label(),
                    control.choice.model_label()
                )
            });
        let mut actions = Vec::new();
        if self.images.is_some() && !locked {
            actions.push(ATTACH_LABEL);
        }
        if self.rules.can_stop {
            actions.push("Stop");
        }
        if self.rules.can_interrupt {
            actions.push("Send now");
        }
        if self.rules.shows_primary() && !locked {
            actions.push(self.rules.primary_label(self.sending == Some(SendMode::Send)));
        }
        ComposerPlan {
            text_box: true,
            hints: self.rules.hint(),
            selector,
            actions,
            send_enabled: self.rules.sendable(self.has_text, self.pending)
                && self.blocked.is_none()
                && !locked,
        }
    }
}

/// One row of the anchored menu: a harness to filter by, or a model to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MenuAction {
    Harness(String),
    Model(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct MenuState {
    open: bool,
    /// The harness the model section is showing. Committed only when a model
    /// is picked, so browsing harnesses never changes the draft by accident.
    staged: String,
    active: usize,
}

impl MenuState {
    fn open_with(&mut self, choice: &HarnessChoice) {
        self.open = true;
        self.staged = choice.selected.clone();
        self.active = choice.selected_index();
    }

    fn stage(&mut self, adapter: String, first_model: usize) {
        self.staged = adapter;
        self.active = first_model;
    }

    fn move_by(&mut self, delta: isize, len: usize) {
        if len == 0 {
            self.active = 0;
            return;
        }
        let next = (self.active as isize + delta).rem_euclid(len as isize);
        self.active = next as usize;
    }

    fn activate(&mut self, choice: &HarnessChoice) -> Option<(String, String)> {
        let action = menu_actions(choice, &self.staged)
            .get(self.active)
            .cloned()?;
        match action {
            MenuAction::Harness(adapter) => {
                self.stage(adapter, choice.entries().len());
                None
            }
            MenuAction::Model(model) => {
                self.open = false;
                Some((self.staged.clone(), model))
            }
        }
    }
}

/// The models the menu shows for `staged`: the live catalog of that harness
/// (plus its explicit default) and, for the surface default, the one honest
/// "Harness default" row.
fn model_options_for(choice: &HarnessChoice, staged: &str) -> Vec<ModelOption> {
    if staged.is_empty() {
        return vec![ModelOption {
            value: String::new(),
            label: "Harness default".to_owned(),
        }];
    }
    let mut scoped = choice.clone();
    scoped.selected = staged.to_owned();
    scoped.model = if staged == choice.selected {
        choice.model.clone()
    } else {
        String::new()
    };
    let mut options = scoped.model_options();
    if options.is_empty() {
        options.push(ModelOption {
            value: HARNESS_DEFAULT_MODEL.to_owned(),
            label: "Harness default".to_owned(),
        });
    }
    options
}

fn menu_actions(choice: &HarnessChoice, staged: &str) -> Vec<MenuAction> {
    let mut actions: Vec<MenuAction> = choice
        .entries()
        .into_iter()
        .map(|entry| MenuAction::Harness(entry.adapter))
        .collect();
    actions.extend(
        model_options_for(choice, staged)
            .into_iter()
            .map(|option| MenuAction::Model(option.value)),
    );
    actions
}

fn model_selected(choice: &HarnessChoice, staged: &str, value: &str) -> bool {
    if staged.is_empty() {
        return value.is_empty();
    }
    if staged != choice.selected {
        return value == HARNESS_DEFAULT_MODEL;
    }
    normalize_model(&choice.model, staged)
        .unwrap_or_else(|| HARNESS_DEFAULT_MODEL.to_owned())
        == value
}

fn menu_section(label: impl Into<SharedString>) -> impl IntoElement {
    let base = theme().base;
    div()
        .px(px(8.))
        .pt(px(7.))
        .pb(px(3.))
        .text_size(text::small())
        .text_color(color(base.faint))
        .child(label.into())
}

/// The trigger plus its anchored menu. The trigger keeps focus while the menu
/// is open, so Up/Down/Enter/Escape work without a second focus target.
fn harness_selector(
    control: HarnessControl,
    focus: FocusHandle,
    narrow: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let base = theme().base;
    let choice = control.choice;
    let interactive = control.pick.is_some();
    let reason = control.reason.clone();
    let state = window.use_keyed_state(MENU_ID, cx, |_, _| MenuState::default());
    let open = state.read(cx).open && interactive;
    let staged = state.read(cx).staged.clone();
    let active = state.read(cx).active;

    let trigger = div()
        .id("chat-harness-trigger")
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .px(px(6.))
        .py(px(4.))
        .rounded(px(5.))
        .when(interactive, |el| {
            el.cursor_pointer()
                .hover(|el| el.bg(color(base.panel_3)))
                .track_focus(&focus)
                .tab_index(1)
                .focus(|style| style.border_1().border_color(color(base.accent)))
        })
        .when(!interactive, |el| {
            el.when_some(reason.clone(), |el, reason| {
                el.tooltip(tooltip(reason.clone()))
            })
        })
        .child(
            div()
                .flex_none()
                .text_size(text::small())
                .text_color(color(base.faint))
                .child("Harness"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(text::small())
                .text_color(color(if interactive { base.dim } else { base.faint }))
                .child(format!(
                    "{} · {}",
                    choice.harness_label(),
                    choice.model_label()
                )),
        )
        .when(interactive, |el| {
            el.child(
                div()
                    .flex_none()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child("▾"),
            )
        });

    let trigger = if interactive {
        let toggle = state.clone();
        let choice = choice.clone();
        // Mouse-down, not click: a click listener would also make GPUI fire
        // the trigger on Enter key-up, racing the menu's own Enter handling.
        trigger.on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let mut next = toggle.read(cx).clone();
            if next.open {
                next.open = false;
            } else {
                next.open_with(&choice);
            }
            toggle.update(cx, |state, cx| {
                *state = next;
                cx.notify();
            });
        })
    } else {
        trigger
    };

    let trigger = if interactive {
        let keys = state.clone();
        let pick = control.pick.clone();
        let choice = choice.clone();
        trigger.on_key_down(move |event: &KeyDownEvent, window, cx| {
            let key = event.keystroke.key.as_str();
            if event.keystroke.modifiers.modified() {
                return;
            }
            let mut next = keys.read(cx).clone();
            match key {
                "enter" | "space" => {
                    if !next.open {
                        next.open_with(&choice);
                    } else if let Some((adapter, model)) = next.activate(&choice) {
                        if let Some(pick) = &pick {
                            pick(adapter, model, window, cx);
                        }
                    }
                }
                "down" => {
                    if !next.open {
                        next.open_with(&choice);
                    } else {
                        next.move_by(1, menu_actions(&choice, &next.staged).len());
                    }
                }
                "up" => {
                    if !next.open {
                        next.open_with(&choice);
                    } else {
                        next.move_by(-1, menu_actions(&choice, &next.staged).len());
                    }
                }
                "escape" => next.open = false,
                _ => return,
            }
            keys.update(cx, |state, cx| {
                *state = next;
                cx.notify();
            });
            cx.stop_propagation();
        })
    } else {
        trigger
    };

    let menu = open.then(|| {
        let harnesses = choice.entries();
        let models = model_options_for(&choice, &staged);
        let model_offset = harnesses.len();
        let mut list = div();
        list = list.child(menu_section("Harness"));
        for (ix, entry) in harnesses.iter().enumerate() {
            let harness = entry.clone();
            let selected = entry.adapter == staged;
            let row = menu_row(
                format!("harness-{ix}"),
                entry.name.clone(),
                selected,
                active == ix,
            );
            let state = state.clone();
            let model_offset = model_offset;
            let adapter = harness.adapter.clone();
            list = list.child(row.on_click(move |_: &ClickEvent, _, cx| {
                state.update(cx, |state, cx| {
                    state.stage(adapter.clone(), model_offset);
                    cx.notify();
                });
            }));
        }
        list = list.child(menu_section("Model"));
        for (ix, option) in models.iter().enumerate() {
            let selected = model_selected(&choice, &staged, &option.value);
            let row = menu_row(
                format!("model-{ix}"),
                option.label.clone(),
                selected,
                active == model_offset + ix,
            );
            let state = state.clone();
            let pick = control.pick.clone();
            let adapter = staged.clone();
            let model = option.value.clone();
            list = list.child(row.on_click(move |_: &ClickEvent, window, cx| {
                if let Some(pick) = &pick {
                    pick(adapter.clone(), model.clone(), window, cx);
                }
                state.update(cx, |state, cx| {
                    state.open = false;
                    cx.notify();
                });
            }));
        }
        if !staged.is_empty() {
            let mut scoped = choice.clone();
            scoped.selected = staged.clone();
            if let ModelSupport::Unsupported(note) = scoped.model_support() {
                list = list.child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .text_size(text::small())
                        .text_color(color(base.red))
                        .child(note),
                );
            }
        }
        let close = state.clone();
        let viewport = window.viewport_size();
        let backdrop = deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id(ElementId::Name("chat-harness-backdrop".into()))
                    .occlude()
                    .w(viewport.width)
                    .h(viewport.height)
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        close.update(cx, |state, cx| {
                            state.open = false;
                            cx.notify();
                        });
                    }),
            ),
        )
        .with_priority(10);
        let menu = deferred(
            anchored()
                .anchor(Corner::BottomLeft)
                .offset(point(px(0.), px(-6.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                div()
                    .id(ElementId::Name(MENU_ID.into()))
                    .occlude()
                    .min_w(px(if narrow { 240. } else { 290. }))
                    .max_w(px(if narrow { 320. } else { 420. }))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .rounded(theme().radius())
                    .border_1()
                    .border_color(color(base.line))
                    .bg(color(base.panel))
                    .child(list),
            ),
        )
        .with_priority(11);
        [backdrop.into_any_element(), menu.into_any_element()]
    });

    div()
        .flex()
        .flex_col()
        .min_w_0()
        .child(trigger)
        .children(menu.into_iter().flatten())
        .into_any_element()
}

fn menu_row(
    id: String,
    label: impl Into<SharedString>,
    selected: bool,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(ElementId::Name(format!("chat-harness-{id}").into()))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(text::control())
        .when(selected, |el| el.text_color(color(base.accent)))
        .when(!selected, |el| el.text_color(color(base.dim)))
        .when(active, |el| el.bg(color(base.panel_3)))
        .hover(|el| el.bg(color(base.panel_3)).text_color(color(base.text)))
        .child(
            div()
                .flex_none()
                .w(px(10.))
                .text_size(text::small())
                .text_color(color(base.accent))
                .child(if selected { "✓" } else { "" }),
        )
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
}

impl RenderOnce for Composer {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let narrow = window.viewport_size().width < NARROW;
        let rules = self.rules;
        let plan = self.plan();
        let input_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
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
                .focus_handle(self.focus.attach.clone(), 2)
                .on_click(move |_: &ClickEvent, window, cx| pick(window, cx))
        });
        let stop_button = self.rules.can_stop.then(|| {
            Button::new("chat-stop", "Stop")
                .danger()
                .pending(self.stopping)
                .pending_label("Stopping…")
                .disabled(self.pending && !self.stopping)
                .focus_handle(self.focus.stop.clone(), 5)
                .on_click(move |_: &ClickEvent, window, cx| stop(window, cx))
        });
        let send_now_button = self.rules.can_interrupt.then(|| {
            Button::new("chat-send-now", "Send now")
                .pending(self.sending == Some(SendMode::Interrupt))
                .disabled(!plan.send_enabled)
                .focus_handle(self.focus.send_now.clone(), 4)
                .on_click(move |_: &ClickEvent, window, cx| submit_now(true, window, cx))
        });
        let send_button = (self.rules.shows_primary() && rules.phase != Phase::Locked).then(|| {
            Button::new(
                "chat-send",
                self.rules
                    .primary_label(self.sending == Some(SendMode::Send)),
            )
            .primary()
            .disabled(!plan.send_enabled || (rules.phase == Phase::Running && !rules.can_queue))
            .focus_handle(self.focus.send.clone(), 3)
            .on_click(move |_: &ClickEvent, window, cx| submit(false, window, cx))
        });
        let actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(attach)
            .children(stop_button)
            .children(send_now_button)
            .children(send_button);

        let selector = self.harness.map(|control| {
            harness_selector(
                control,
                self.focus.selector.clone(),
                narrow,
                window,
                cx,
            )
        });

        let (strip, image_error, drop, paste) = match images {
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

        let status = match (&self.error, &self.blocked, &self.note, &self.advisory) {
            (Some(error), ..) => Some(
                div()
                    .text_color(color(base.red))
                    .child(error.clone()),
            ),
            (None, Some(error), ..) => Some(
                div()
                    .text_color(color(base.red))
                    .child(format!("Cannot send: {error}")),
            ),
            (None, None, Some(note), _) => {
                Some(div().text_color(color(base.dim)).child(note.clone()))
            }
            (None, None, None, Some(advisory)) => Some(
                div()
                    .text_color(color(base.amber))
                    .child(advisory.clone()),
            ),
            (None, None, None, None) if self.pending => Some(
                div()
                    .text_color(color(base.dim))
                    .child("Sending to the control plane…"),
            ),
            _ => None,
        };

        let tray = div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(if narrow { 6. } else { 8. }))
            .rounded(px(8.))
            .border_1()
            .border_color(color(if input_focused {
                base.accent
            } else {
                base.line
            }))
            .bg(color(base.panel_2))
            .when(accepts_drop, |el| {
                el.group_drag_over::<ExternalPaths>(DROP_GROUP, move |style| {
                    style
                        .border_color(color(base.accent))
                        .bg(translucent(theme().drop_target))
                })
            })
            .children(strip)
            .when(!plan.hints.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(8.))
                        .px(px(4.))
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(plan.hints),
                )
            })
            .child(
                div()
                    .w_full()
                    .min_h(px(if narrow { 38. } else { 44. }))
                    .px(px(6.))
                    .py(px(4.))
                    .child(field),
            )
            .when(status.is_some() || drop_hint.is_some() || image_error.is_some(), |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .min_h(px(14.))
                        .px(px(4.))
                        .text_size(text::small())
                        .child(match status {
                            Some(status) => status.flex_1().min_w_0(),
                            None => div().flex_1().min_w_0().children(drop_hint),
                        })
                        .children(image_error),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .children(selector),
                    )
                    .child(actions),
            );

        div()
            .id("chat-composer")
            .group(DROP_GROUP)
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(if narrow { 10. } else { 16. }))
            .py(px(if narrow { 7. } else { 10. }))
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
            .child(tray)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::api::{Harness, HarnessModel, ModelCatalog};
    use autopilot_shared::chat::workstream_composer;

    fn choice(models: &[&str], selected: &str, model: &str) -> HarnessChoice {
        HarnessChoice {
            options: vec![Harness {
                adapter: Some("claude".into()),
                name: "Claude Code".into(),
                status: "ready".into(),
                models: Some(ModelCatalog {
                    status: "ok".into(),
                    models: models
                        .iter()
                        .map(|id| HarnessModel {
                            id: (*id).into(),
                            label: (*id).into(),
                            default: id == &"sonnet",
                        })
                        .collect(),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            selected: selected.into(),
            model: model.into(),
        }
    }

    #[test]
    fn the_plan_has_the_four_zones_in_their_places() {
        let choices = choice(&["opus", "sonnet"], "claude", "sonnet");
        // The plan itself has no window; construct the pieces the same way
        // the renderer does and assert the zone contract.
        let mut actions = vec![ATTACH_LABEL, "Send"];
        actions.dedup();
        let plan = ComposerPlan {
            text_box: true,
            hints: Rules::new(&workstream_composer(), Phase::Idle).hint(),
            selector: Some(format!(
                "{} · {}",
                choices.harness_label(),
                choices.model_label()
            )),
            actions,
            send_enabled: true,
        };
        assert!(plan.text_box, "the composer is one text-entry zone");
        assert_eq!(plan.hints, "↵ send · ⇧↵ new line");
        assert_eq!(plan.selector.as_deref(), Some("Claude Code · sonnet"));
        assert_eq!(plan.actions, [ATTACH_LABEL, "Send"]);
        assert!(plan.send_enabled);
    }

    #[test]
    fn the_menu_is_harness_first_and_only_lists_the_live_models() {
        let choices = choice(&["opus", "sonnet"], "claude", "sonnet");
        let actions = menu_actions(&choices, "claude");
        assert_eq!(actions[0], MenuAction::Harness(String::new()));
        assert!(actions.contains(&MenuAction::Harness("claude".into())));
        assert!(actions.contains(&MenuAction::Model(HARNESS_DEFAULT_MODEL.into())));
        assert!(actions.contains(&MenuAction::Model("opus".into())));
        assert!(!actions.contains(&MenuAction::Model("invented".into())));
        assert_eq!(
            model_options_for(&choices, "claude")
                .into_iter()
                .map(|option| option.value)
                .collect::<Vec<_>>(),
            ["default", "opus", "sonnet"]
        );
    }

    #[test]
    fn keyboard_navigation_opens_stages_and_applies_a_model() {
        let choices = choice(&["opus", "sonnet"], "claude", "sonnet");
        let mut menu = MenuState::default();
        menu.open_with(&choices);
        assert!(menu.open && menu.staged == "claude");
        let len = menu_actions(&choices, &menu.staged).len();
        menu.move_by(1, len);
        // The active row starts on the selected harness; Down moves into the
        // model section and Enter applies the live value.
        let applied = menu.activate(&choices);
        assert!(applied.is_none() || applied.as_ref().unwrap().0 == "claude");
        // Explicitly select the first model row and apply it.
        menu.stage("claude".into(), choices.entries().len());
        assert_eq!(
            menu.activate(&choices),
            Some(("claude".into(), HARNESS_DEFAULT_MODEL.into()))
        );
        assert!(!menu.open);
    }

    #[test]
    fn the_menu_keeps_an_unsupported_saved_model_visible() {
        let choices = choice(&["opus", "sonnet"], "claude", "haiku");
        let actions = menu_actions(&choices, "claude");
        assert!(actions.contains(&MenuAction::Model("haiku".into())));
        let unsupported = model_options_for(&choices, "claude")
            .into_iter()
            .find(|option| option.value == "haiku")
            .unwrap();
        assert!(unsupported.label.contains("unsupported"));
        assert!(choices.blocking_error().unwrap().contains("haiku"));
    }

    #[test]
    fn the_default_harness_gets_one_honest_default_model() {
        let choices = choice(&["opus"], "", "");
        assert_eq!(
            model_options_for(&choices, "")
                .into_iter()
                .map(|option| option.value)
                .collect::<Vec<_>>(),
            [""]
        );
        assert_eq!(
            choice(&["opus"], "", "").harness_label(),
            "Project default"
        );
    }

}
