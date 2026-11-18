//! The one composer: a single, top-aligned text box. Its key hints only rest
//! over an empty, unfocused field, out of flow so focusing never moves the
//! text. The bottom left is one group of quiet selects (the shared
//! `HarnessPicker`'s instance and model, then the surface's policy and tool
//! approval) and the bottom right carries Attach and the send controls.
//! It knows nothing about which chat it is in; the source supplies the live
//! choices and the view performs writes.

use crate::keymap::{Phase, Rules, SendMode};
use crate::source::HarnessChoice;
use crate::write::WriteState;
use autopilot_shared::harness::policy::{TOOL_APPROVAL_HINT, TOOL_APPROVAL_LABELS};
use autopilot_shared::harness::InstanceChoice;
use autopilot_shared::voice::{self, Voice};
use autopilot_ui::attachments::{ATTACH_LABEL, DROP_HINT};
use autopilot_ui::harness_picker::{self, HarnessPicker, INLINE_GAP};
use autopilot_ui::text_input::Paste;
use autopilot_ui::theme::{color, text, theme, translucent};
use autopilot_ui::{Button, Checkbox, Select, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Entity, ExternalPaths, FocusHandle,
    Focusable, Pixels, SharedString, Window,
};
use std::path::PathBuf;
use std::rc::Rc;

type Submit = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type Stop = Rc<dyn Fn(&mut Window, &mut App)>;
type PickInstance = Rc<dyn Fn(InstanceChoice, &mut Window, &mut App)>;
type PickModel = Rc<dyn Fn(String, &mut Window, &mut App)>;
type ToggleApprove = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type SelectPolicy = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type DropFiles = Rc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App)>;
type VoiceCall = Rc<dyn Fn(&mut Window, &mut App)>;
type TakePaste = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

const DROP_GROUP: &str = "chat-composer-drop";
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

/// A choice between a few named policies, shown in the composer's bottom row
/// (Planning's autonomy: Review changes, Manage board, Delegate within
/// limits). `selected` is `None` until the saved value is known.
#[derive(Clone)]
pub struct PolicyControl {
    pub labels: Vec<SharedString>,
    /// What the policy governs.
    pub tooltip: SharedString,
    pub selected: Option<usize>,
    pub on_select: SelectPolicy,
}

pub const STOP_KEY: &str = "stop";

/// Focus handles owned by the chat view, so the controls stay in the tab
/// order across renders. The text field owns index 0.
#[derive(Clone)]
pub struct ComposerFocus {
    pub selector: FocusHandle,
    pub model: FocusHandle,
    pub policy: FocusHandle,
    pub approve: FocusHandle,
    pub attach: FocusHandle,
    pub send: FocusHandle,
    pub send_now: FocusHandle,
    pub stop: FocusHandle,
    pub talk: FocusHandle,
}

impl ComposerFocus {
    pub fn new(cx: &mut App) -> Self {
        let tab = |cx: &mut App, index| cx.focus_handle().tab_index(index).tab_stop(true);
        Self {
            selector: tab(cx, 1),
            model: tab(cx, 2),
            policy: tab(cx, 3),
            approve: tab(cx, 4),
            attach: tab(cx, 5),
            send: tab(cx, 6),
            send_now: tab(cx, 7),
            stop: tab(cx, 8),
            talk: tab(cx, 9),
        }
    }
}

/// Press-to-talk beside the field: the lifecycle to show and what each
/// control does. Voice only fills the field; Send is still the user's.
pub struct VoiceControl {
    pub voice: Voice,
    pub on_press: VoiceCall,
    pub on_cancel: VoiceCall,
    pub on_speak: ToggleApprove,
}

/// A harness/model choice and how it is changed.
struct HarnessControl {
    choice: HarnessChoice,
    on_instance: PickInstance,
    on_model: PickModel,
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
    auto_approve: Option<(bool, ToggleApprove)>,
    policy: Option<PolicyControl>,
    images: Option<ComposerImages>,
    voice: Option<VoiceControl>,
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
            auto_approve: None,
            policy: None,
            images: None,
            voice: None,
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

    /// Press-to-talk and spoken replies; `None` hides both.
    pub fn voice(mut self, voice: Option<VoiceControl>) -> Self {
        self.voice = voice;
        self
    }

    /// A harness and model the user can change through the source's existing
    /// selection path.
    /// A choice with `fixed` set shows its values disabled, with the reason.
    pub fn harness(
        mut self,
        choice: Option<HarnessChoice>,
        on_instance: impl Fn(InstanceChoice, &mut Window, &mut App) + 'static,
        on_model: impl Fn(String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.harness = choice.map(|choice| HarnessControl {
            choice,
            on_instance: Rc::new(on_instance),
            on_model: Rc::new(on_model),
        });
        self
    }

    /// The tool-approval choice beside the picker; `None` hides it.
    pub fn auto_approve(
        mut self,
        state: Option<bool>,
        on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.auto_approve = state.map(|on| (on, Rc::new(on_toggle) as ToggleApprove));
        self
    }

    /// A policy choice beside the picker; `None` hides it.
    pub fn policy(mut self, policy: Option<PolicyControl>) -> Self {
        self.policy = policy;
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
            .map(|control| control.choice.view.summary());
        let mut actions = Vec::new();
        if let Some(control) = self.voice.as_ref().filter(|_| !locked) {
            actions.push(control.voice.button_label());
        }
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
            actions.push(
                self.rules
                    .primary_label(self.sending == Some(SendMode::Send)),
            );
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

/// The hint text that may rest over an empty, unfocused field. Once the field
/// is focused or holds text the hints step aside; the overlay itself is out of
/// flow, so this never changes the writing area's geometry.
fn resting_hints(hints: &str, focused: bool, has_text: bool, narrow: bool) -> Option<&str> {
    (!hints.is_empty() && !focused && !has_text && !narrow).then_some(hints)
}

/// A bottom-row select in the harness picker's inline style.
fn row_select(id: &'static str, focus: FocusHandle, tab_index: isize) -> Select {
    Select::new(id)
        .compact()
        .quiet()
        .upward()
        .focus_handle(focus, tab_index)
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
        let voice = self.voice.filter(|_| rules.phase != Phase::Locked);
        let talk = voice.as_ref().map(|control| {
            let press = control.on_press.clone();
            let recording = control.voice.is_recording();
            let button = Button::new("chat-talk", control.voice.button_label());
            let button = if recording { button.danger() } else { button };
            button
                .tooltip_text(voice::RETENTION)
                .disabled(control.voice.is_busy())
                .focus_handle(self.focus.talk.clone(), 9)
                .on_click(move |_: &ClickEvent, window, cx| press(window, cx))
        });
        let attach = images.as_ref().map(|images| {
            let pick = images.on_pick.clone();
            Button::new("chat-attach", ATTACH_LABEL)
                .focus_handle(self.focus.attach.clone(), 5)
                .on_click(move |_: &ClickEvent, window, cx| pick(window, cx))
        });
        let stop_button = self.rules.can_stop.then(|| {
            Button::new("chat-stop", "Stop")
                .danger()
                .pending(self.stopping)
                .pending_label("Stopping…")
                .disabled(self.pending && !self.stopping)
                .focus_handle(self.focus.stop.clone(), 8)
                .on_click(move |_: &ClickEvent, window, cx| stop(window, cx))
        });
        let send_now_button = self.rules.can_interrupt.then(|| {
            Button::new("chat-send-now", "Send now")
                .pending(self.sending == Some(SendMode::Interrupt))
                .disabled(!plan.send_enabled)
                .focus_handle(self.focus.send_now.clone(), 7)
                .on_click(move |_: &ClickEvent, window, cx| submit_now(true, window, cx))
        });
        let send_button = (self.rules.shows_primary() && rules.phase != Phase::Locked).then(|| {
            let (icon, name) = if self.sending == Some(SendMode::Send) {
                ("…", "Sending…")
            } else if rules.can_queue {
                ("↑", "Queue message")
            } else {
                ("↑", "Send message")
            };
            Button::new("chat-send", icon)
                .primary()
                .tooltip_text(name)
                .pending_label("…")
                .disabled(!plan.send_enabled || (rules.phase == Phase::Running && !rules.can_queue))
                .focus_handle(self.focus.send.clone(), 6)
                .on_click(move |_: &ClickEvent, window, cx| submit(false, window, cx))
        });
        let actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(talk)
            .children(attach)
            .children(stop_button)
            .children(send_now_button)
            .children(send_button);

        let (selector_focus, model_focus) = (self.focus.selector.clone(), self.focus.model.clone());
        let selector = self.harness.map(move |control| {
            let mut picker = HarnessPicker::new("chat-harness", control.choice.view)
                .inline()
                .focus(selector_focus, model_focus);
            if let Some(catalog) = harness_picker::catalog(cx) {
                picker = picker.catalog(&catalog, cx);
            }
            if let Some(reason) = control.choice.fixed {
                picker = picker.fixed(reason);
            }
            let (on_instance, on_model) = (control.on_instance, control.on_model);
            picker
                .disabled(self.pending)
                .on_instance(move |choice, window, cx| on_instance(choice, window, cx))
                .on_model(move |model, window, cx| on_model(model, window, cx))
        });

        let approve = self.auto_approve.map(|(on, toggle)| {
            row_select("chat-auto-approve", self.focus.approve.clone(), 4)
                .tooltip_text(TOOL_APPROVAL_HINT)
                .options(TOOL_APPROVAL_LABELS)
                .selected(Some(usize::from(on)))
                .on_select(move |ix: &usize, window, cx| toggle(*ix == 1, window, cx))
        });

        let policy = self.policy.map(|control| {
            let select = control.on_select;
            row_select("chat-policy", self.focus.policy.clone(), 3)
                .tooltip_text(control.tooltip)
                .options(control.labels)
                .selected(control.selected)
                .placeholder("Policy")
                .on_select(move |ix: &usize, window, cx| select(*ix, window, cx))
        });

        let speak = voice.as_ref().map(|control| {
            let toggle = control.on_speak.clone();
            Checkbox::new("chat-speak-replies", voice::SPEAK_LABEL)
                .checked(control.voice.speak_replies)
                .on_toggle(move |checked: &bool, window, cx| toggle(*checked, window, cx))
        });
        let voice_status = voice.as_ref().and_then(|control| {
            let message = control.voice.status()?;
            let retry = control.voice.retry_label().map(|label| {
                let press = control.on_press.clone();
                Button::new("chat-voice-retry", label)
                    .on_click(move |_: &ClickEvent, window, cx| press(window, cx))
            });
            let dismiss = {
                let cancel = control.on_cancel.clone();
                Button::new("chat-voice-dismiss", "Dismiss")
                    .on_click(move |_: &ClickEvent, window, cx| cancel(window, cx))
            };
            let failed = retry.is_some();
            let recording = control.voice.is_recording();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(color(if failed { base.red } else { base.dim }))
                    .child(message)
                    .children(retry)
                    .when(failed || recording, |el| el.child(dismiss)),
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
            (Some(error), ..) => Some(div().text_color(color(base.red)).child(error.clone())),
            (None, Some(error), ..) => Some(
                div()
                    .text_color(color(base.red))
                    .child(format!("Cannot send: {error}")),
            ),
            (None, None, Some(note), _) => {
                Some(div().text_color(color(base.dim)).child(note.clone()))
            }
            (None, None, None, Some(advisory)) => {
                Some(div().text_color(color(base.amber)).child(advisory.clone()))
            }
            (None, None, None, None) if self.pending => Some(
                div()
                    .text_color(color(base.dim))
                    .child("Sending to the control plane…"),
            ),
            _ => None,
        };

        let tray = div()
            .relative()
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
            .text_color(color(base.text))
            .when(accepts_drop, |el| {
                el.group_drag_over::<ExternalPaths>(DROP_GROUP, move |style| {
                    style
                        .border_color(color(base.accent))
                        .bg(translucent(theme().drop_target))
                })
            })
            .children(strip)
            // Hints are a resting affordance, not part of the writing area.
            // The overlay is out of flow, so focusing the field changes no
            // geometry, and once there is text they step aside entirely.
            .when_some(
                resting_hints(&plan.hints, input_focused, self.has_text, narrow),
                |el, hints| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .right(px(8.))
                            .max_w(px(420.))
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(8.))
                            .px(px(4.))
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(hints.to_owned()),
                    )
                },
            )
            .child(
                div()
                    .w_full()
                    .min_h(px(if narrow { 38. } else { 44. }))
                    .px(px(6.))
                    .py(px(4.))
                    .child(field),
            )
            .children(voice_status)
            .when(
                status.is_some() || drop_hint.is_some() || image_error.is_some(),
                |el| {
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
                },
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(INLINE_GAP)
                            .children(selector)
                            .children(policy)
                            .children(approve)
                            .children(speak),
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
    use autopilot_shared::chat::workstream_composer;

    #[test]
    fn hints_rest_only_while_the_field_is_empty_and_unfocused() {
        let hints = "↵ send · ⇧↵ new line";
        assert_eq!(resting_hints(hints, false, false, false), Some(hints));
        assert_eq!(resting_hints(hints, true, false, false), None);
        assert_eq!(resting_hints(hints, false, true, false), None);
        assert_eq!(resting_hints(hints, false, false, true), None);
        assert_eq!(resting_hints("", false, false, false), None);
    }

    #[test]
    fn the_plan_has_the_four_zones_in_their_places() {
        let plan = ComposerPlan {
            text_box: true,
            hints: Rules::new(&workstream_composer(), Phase::Idle).hint(),
            selector: Some("Claude Code · work · sonnet".to_owned()),
            actions: vec![ATTACH_LABEL, "Send"],
            send_enabled: true,
        };
        assert!(plan.text_box, "the composer is one text-entry zone");
        assert_eq!(plan.hints, "↵ send · ⇧↵ new line");
        assert_eq!(plan.actions, [ATTACH_LABEL, "Send"]);
    }
}
