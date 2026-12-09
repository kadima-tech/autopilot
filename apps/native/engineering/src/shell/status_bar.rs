//! The status bar: connection health on the left, one combined harness and
//! allowance control beside it, then the voice mode control, and the online
//! runtimes on the right. The
//! combined control shows the active instance's plan and its daily/weekly
//! windows in one line; pressing it opens the allowance of every harness
//! instance in an anchored popover.
//!
//! Occasional actions do not live here: Report bug is in the command palette
//! and the Help menu, the event cursor is not shown at all, and the control
//! plane's origin is in the connection tooltip.

use autopilot_shared::present::Tone;
use autopilot_shared::harness::instances::AllowanceMeter;
use autopilot_shared::usage::HarnessHealth;
use autopilot_shared::voice::{State as VoiceState, WAKE_PHRASE};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, DotTone, Meter, StatusDot};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};
use std::rc::Rc;

/// A status-bar control's press handler.
pub type OnPress = Rc<dyn Fn(&mut Window, &mut App)>;

/// The combined harness + allowance control: the active instance's name,
/// model, health and its own plan and windows.
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessSegment {
    pub label: String,
    pub model: Option<String>,
    pub health: HarnessHealth,
    pub detail: String,
    /// The full plan/windows sentence for the tooltip, or a plain statement
    /// that the instance reported none.
    pub allowance: String,
    /// The plan-free text used when there is no meter to draw.
    pub compact: String,
    /// The visual meters: percentages as bars, balances as money left.
    pub meters: Vec<AllowanceMeter>,
    pub allowance_tone: Tone,
    /// The age of a reading that could not be refreshed (`read 12m ago`).
    pub stale: Option<String>,
}

impl HarnessSegment {
    fn tone(&self) -> DotTone {
        self.health.tone().into()
    }

    fn text(&self) -> String {
        let mut text_ = self.label.clone();
        if let Some(model) = &self.model {
            text_.push_str(&format!(" · {model}"));
        }
        text_
    }

    /// Healthy is the default, so only a problem needs a word beside the dot.
    fn health_word(&self) -> Option<&'static str> {
        (self.health != HarnessHealth::Healthy).then(|| self.health.label())
    }

    fn tooltip(&self) -> String {
        let mut parts = vec![self.text(), self.allowance.clone()];
        parts.extend(self.stale.clone());
        if !self.detail.trim().is_empty() {
            parts.push(self.detail.clone());
        }
        parts.push("Press to see every account's allowance.".to_owned());
        parts.join(" · ")
    }
}

/// The voice mode control: a dot, the state in words and a ▾. Pressing it
/// opens the voice popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSegment {
    pub label: String,
    pub tone: Tone,
    pub tooltip: String,
}

impl VoiceSegment {
    pub fn of(state: &VoiceState) -> Self {
        let tooltip = match state {
            VoiceState::Off => "Voice mode is off. Press to turn it on.".to_owned(),
            VoiceState::Unavailable(why) => format!("{} {}", why.reason(), why.fix()),
            VoiceState::Waiting => {
                format!("Say “{WAKE_PHRASE}”, then what you want. Press for voice mode.")
            }
            _ => format!("Say “{WAKE_PHRASE}” to interrupt. Press for voice mode."),
        };
        Self {
            label: state.label(),
            tone: state.tone(),
            tooltip,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    /// Painted from what the last session read, this old, while the control plane answers.
    Cached(String),
    Live,
    Reconnecting(String),
    /// The control plane has not answered yet.
    Offline(String),
}

impl Connection {
    fn dot(&self) -> (DotTone, &'static str) {
        match self {
            Connection::Live => (DotTone::Live, "live"),
            Connection::Connecting => (DotTone::Idle, "connecting"),
            Connection::Cached(_) => (DotTone::Idle, "cached"),
            Connection::Reconnecting(_) => (DotTone::Warning, "reconnecting"),
            Connection::Offline(_) => (DotTone::Error, "offline"),
        }
    }

    /// The web store's connection word.
    pub fn label(&self) -> &'static str {
        self.dot().1
    }

    /// Live is the default, so its word is redundant beside the dot; a
    /// connecting, reconnecting or offline state still says so in words.
    fn word(&self) -> Option<String> {
        match self {
            Connection::Live => None,
            Connection::Cached(age) => Some(format!("showing what was read {age} ago")),
            other => Some(other.label().to_owned()),
        }
    }

    fn problem(&self) -> Option<&str> {
        match self {
            Connection::Reconnecting(error) | Connection::Offline(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(IntoElement)]
pub struct StatusBar {
    pub connection: Connection,
    pub runtimes: String,
    pub origin: SharedString,
    pub note: Option<SharedString>,
    pub harness: Option<HarnessSegment>,
    pub on_harness: Option<OnPress>,
    /// The anchored allowance panel, rendered above the combined control.
    pub usage_popover: Vec<AnyElement>,
    pub voice: Option<VoiceSegment>,
    pub on_voice: Option<OnPress>,
    /// The anchored voice panel, rendered above the voice control.
    pub voice_popover: Vec<AnyElement>,
    /// The standing Report bug action at the right end.
    pub report: Option<AnyElement>,
}

impl RenderOnce for StatusBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let StatusBar {
            connection,
            runtimes,
            origin,
            note,
            harness,
            on_harness,
            usage_popover,
            voice,
            on_voice,
            voice_popover,
            report,
        } = self;
        let connection_word = connection.word();
        let problem = connection.problem().map(str::to_owned);
        let connection_hint = match &problem {
            Some(problem) => format!("Control plane: {origin} · {problem}"),
            None => format!("Control plane: {origin}"),
        };
        // The connection dot is gone; while live and healthy the bar starts
        // with the harness. A non-live state still says its word, and the
        // tooltip keeps the control plane's origin reachable.
        let connection_block = (connection_word.is_some() || problem.is_some()).then(|| {
            div()
                .id("status-connection")
                .flex_none()
                .min_w_0()
                .max_w(px(360.))
                .flex()
                .items_center()
                .gap(px(5.))
                .tooltip(tooltip(connection_hint))
                .when_some(connection_word, |el, word| el.child(word))
                .when_some(problem, |el, problem| {
                    el.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(color(base.amber))
                            .child(problem),
                    )
                })
                .into_any_element()
        });

        let harness = harness.map(|harness| {
            let press = on_harness;
            let tooltip_text = format!("{} · Control plane: {origin}", harness.tooltip());
            let (health_tone, health_word, health_color) = (
                harness.tone(),
                harness.health_word(),
                theme().tone(harness.health.tone()),
            );
            let (text_, compact, allowance_color, stale, meters) = (
                harness.label.clone(),
                harness.compact.clone(),
                theme().tone(harness.allowance_tone),
                harness.stale,
                harness.meters,
            );
            let allowance_el = if meters.is_empty() {
                div()
                    .min_w_0()
                    .max_w(px(320.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(color(allowance_color))
                    .child(compact)
                    .into_any_element()
            } else {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(meters.into_iter().map(compact_meter))
                    .into_any_element()
            };
            let trigger = div()
                .id("status-harness")
                .min_w_0()
                .max_w(px(620.))
                .flex()
                .items_center()
                .gap(px(5.))
                .overflow_hidden()
                .when_some(press, |el, press| {
                    el.cursor_pointer()
                        .rounded(px(4.))
                        .hover(move |el| el.bg(color(base.panel_3)))
                        .tooltip(tooltip(tooltip_text))
                        .on_click(move |_, window, cx| press(window, cx))
                })
                .child(div().flex_none().child(StatusDot::new(health_tone)))
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(240.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(color(base.text))
                        .child(text_),
                )
                .when_some(health_word, |el, word| {
                    el.child(
                        div()
                            .flex_none()
                            .text_color(color(health_color))
                            .child(word),
                    )
                })
                .child(div().flex_none().text_color(color(base.faint)).child("·"))
                .child(allowance_el)
                .when_some(stale, |el, stale| {
                    el.child(
                        div()
                            .flex_none()
                            .text_color(color(base.amber))
                            .child(stale),
                    )
                });
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .max_w(px(620.))
                .child(trigger)
                .children(usage_popover)
        });

        let voice = voice.map(|voice| {
            let trigger = div()
                .id("status-voice")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(4.))
                .rounded(px(4.))
                .when_some(on_voice, |el, press| {
                    el.cursor_pointer()
                        .hover(move |el| el.bg(color(base.panel_3)))
                        .tooltip(tooltip(voice.tooltip.clone()))
                        .on_click(move |_, window, cx| press(window, cx))
                })
                .child(StatusDot::new(voice.tone.into()))
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(color(base.dim))
                        .child(voice.label),
                )
                .child(div().text_color(color(base.faint)).child("▾"));
            div()
                .flex()
                .flex_col()
                .flex_none()
                .child(trigger)
                .children(voice_popover)
        });

        div()
            .h(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            // Part of the chrome around the content card, like the rail.
            .px(px(16.))
            .bg(color(base.panel))
            .text_size(text::small())
            .text_color(color(base.faint))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .when_some(connection_block, |el, block| el.child(block))
                    .when_some(harness, |el, harness| el.child(harness))
                    .when_some(voice, |el, voice| el.child(voice))
                    .when_some(note, |el, note| {
                        el.child(
                            div()
                                .min_w_0()
                                .max_w(px(320.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(color(base.dim))
                                .child(note),
                        )
                    }),
            )
            .child(div().flex_none().child(runtimes))
            .children(report)
    }
}

/// One window in the compact bar: a labelled bar for a percentage, or the
/// balance line for a credit-metered harness. No numbers in the bar itself.
fn compact_meter(meter: AllowanceMeter) -> AnyElement {
    let base = theme().base;
    match meter.percent {
        Some(percent) => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(9.5))
                    .text_color(color(base.faint))
                    .child(meter.label),
            )
            .child(
                Meter::new(percent / 100.)
                    .width(px(28.))
                    .height(px(4.))
                    .tone(meter.tone),
            )
            .into_any_element(),
        None => div()
            .flex_none()
            .text_color(color(theme().tone(meter.tone)))
            .child(meter.line)
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment() -> HarnessSegment {
        HarnessSegment {
            label: "Claude Code".to_owned(),
            model: Some("opus".to_owned()),
            health: HarnessHealth::Healthy,
            detail: "v2.1 · 2 accounts".to_owned(),
            allowance: "Claude Max · 5h 42% · wk 12%".to_owned(),
            compact: "no usage reported".to_owned(),
            meters: Vec::new(),
            allowance_tone: Tone::Green,
            stale: None,
        }
    }

    #[test]
    fn the_bar_names_only_the_harness_but_the_tooltip_keeps_the_model() {
        let segment = segment();
        assert_eq!(segment.label, "Claude Code");
        assert_eq!(segment.text(), "Claude Code · opus");
        assert_eq!(segment.allowance, "Claude Max · 5h 42% · wk 12%");
        assert_eq!(segment.tone(), DotTone::Live);
        assert_eq!(segment.health_word(), None, "healthy needs no word");
        assert!(!segment.text().contains('@'), "the account email is not the label");
        assert!(segment.tooltip().contains("every account"));
    }

    #[test]
    fn health_problems_stay_text_not_only_colour() {
        let mut segment = segment();
        segment.health = HarnessHealth::NeedsAttention;
        assert_eq!(segment.health_word(), Some("needs attention"));
        assert_eq!(segment.tone(), DotTone::Warning);

        segment.health = HarnessHealth::Unavailable;
        assert_eq!(segment.health_word(), Some("unavailable"));
        assert_eq!(segment.tone(), DotTone::Error);
    }

    #[test]
    fn a_stale_reading_is_marked_in_the_line_and_the_tooltip() {
        let mut segment = segment();
        segment.stale = Some("read 12m ago".into());
        segment.allowance_tone = Tone::Amber;
        assert!(segment.tooltip().contains("read 12m ago"));
    }

    #[test]
    fn the_voice_control_says_every_state_in_words() {
        use autopilot_shared::voice::{Thinking, Unavailable};
        let cases = [
            (VoiceState::Off, "Voice off", Tone::Faint),
            (VoiceState::Waiting, "Listening for “Hey Autopilot”", Tone::Green),
            (
                VoiceState::Listening {
                    deadline: 0,
                    speaking: true,
                },
                "Listening…",
                Tone::Accent,
            ),
            (
                VoiceState::Thinking(Thinking::Sent {
                    since: 0,
                    interjection: None,
                }),
                "Thinking…",
                Tone::Accent,
            ),
            (VoiceState::Speaking { id: 1 }, "Speaking…", Tone::Accent),
            (
                VoiceState::Unavailable(Unavailable::Downloading { percent: 40 }),
                "Downloading voice models · 40%",
                Tone::Faint,
            ),
            (
                VoiceState::Unavailable(Unavailable::PermissionDenied),
                "Microphone access is off",
                Tone::Amber,
            ),
            (
                VoiceState::Unavailable(Unavailable::NoMicrophone("unplugged".into())),
                "No microphone",
                Tone::Amber,
            ),
            (
                VoiceState::Unavailable(Unavailable::ModelsMissing),
                "Voice models are missing",
                Tone::Amber,
            ),
            (
                VoiceState::Unavailable(Unavailable::DownloadFailed("offline".into())),
                "Voice models did not download",
                Tone::Amber,
            ),
            (
                VoiceState::Unavailable(Unavailable::EngineFailed("bad model".into())),
                "Voice is unavailable",
                Tone::Amber,
            ),
        ];
        for (state, label, tone) in cases {
            let segment = VoiceSegment::of(&state);
            assert_eq!(segment.label, label);
            assert_eq!(segment.tone, tone, "{label}");
            assert!(!segment.tooltip.is_empty(), "{label}");
        }
        let denied = VoiceSegment::of(&VoiceState::Unavailable(Unavailable::PermissionDenied));
        assert!(denied.tooltip.contains("Privacy & Security"), "the fix is in the tooltip");
    }

    #[test]
    fn connection_states_have_words_and_tones() {
        assert_eq!(Connection::Live.label(), "live");
        assert_eq!(Connection::Live.word(), None, "the live word is redundant");
        assert_eq!(Connection::Connecting.word().as_deref(), Some("connecting"));
        assert_eq!(Connection::Cached("3 minutes".into()).word().as_deref(), Some("showing what was read 3 minutes ago"));
        assert_eq!(Connection::Connecting.label(), "connecting");
        assert_eq!(
            Connection::Reconnecting("stream lost".into()).label(),
            "reconnecting"
        );
        assert_eq!(Connection::Offline("no answer".into()).label(), "offline");
    }
}
