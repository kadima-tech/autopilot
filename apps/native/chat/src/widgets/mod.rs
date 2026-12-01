//! The built-in widgets every chat can render, the agent's stream (tool
//! calls, progress, files, commits, tests) included. Feature widgets (a pull
//! request, a planning action…) live with their feature and are registered on
//! top of [`builtins`].

mod a2ui;
mod activity;
mod agent_thread;
mod agent_stream;
mod approval;
mod card;
mod config;
mod diff;
pub mod images;
mod message;
mod run_status;
mod tool;

pub use a2ui::{A2uiStore, Reply, SurfaceView};
pub use activity::Activity;
pub use agent_thread::AgentThread;
pub use agent_stream::{GitCommit, RunProgress, TestResult};
pub use tool::ToolCallRow;
pub use approval::{
    approval_command, choice_option, Approval, ALWAYS_ALLOW, APPROVE, AUTO_APPROVE, DENY, INVESTIGATION_ACTIONS, INVESTIGATION_CARD,
};
pub use card::AttentionCard;
pub use config::ConfigurationRequest;
pub use diff::DiffSummary;
pub use images::Image;
pub use message::{Answer, Line, Prompt, Thinking};
pub use run_status::RunStatus;

use crate::registry::{ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::present::Tone;
use autopilot_ui::mono;
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use gpui::{div, prelude::*, AnyElement, App, SharedString, Window};

/// The registry with every built-in widget and the fallback.
pub fn builtins() -> WidgetRegistry {
    WidgetRegistry::new(Fallback)
        .with(Prompt)
        .with(Answer)
        .with(Line)
        .with(Thinking)
        .with(Activity)
        .with(AgentThread)
        .with(Approval)
        .with(ConfigurationRequest)
        .with(RunStatus)
        .with(Image)
        .with(DiffSummary::diff())
        .with(DiffSummary::file_changed())
        .with(ToolCallRow)
        .with(RunProgress)
        .with(GitCommit)
        .with(TestResult)
}

/// An entry with no widget: its source event type, so nothing vanishes.
pub struct Fallback;

impl ChatWidget for Fallback {
    fn kind(&self) -> &'static str {
        "fallback"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let label = entry
            .widget
            .as_ref()
            .map(|widget| widget.kind.as_str().to_owned())
            .or_else(|| entry.event_type.clone())
            .unwrap_or_else(|| entry.text().to_owned());
        tone_line(Tone::Faint).child(mono(label)).into_any_element()
    }
}

/// A one-line row of small text in `tone`, the shape most event rows take.
pub fn tone_line(tone: Tone) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(gpui::px(6.))
        .text_size(text::control())
        .text_color(color(theme().tone(tone)))
}

/// Faint trailing detail on a [`tone_line`], cut to one line.
pub fn detail(text: impl Into<SharedString>) -> gpui::Div {
    summary_text(text).text_color(color(theme().base.faint))
}

/// A disclosure row's title, cut to one line.
pub fn summary_text(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text.into())
}

/// The mono, dim time and facts after a row's title: `8s · exit 0`.
pub fn meta(content: impl IntoElement) -> gpui::Div {
    div()
        .flex_none()
        .font_family(MONO_FONT)
        .text_size(text::control())
        .text_color(color(theme().base.dim))
        .child(content)
}
