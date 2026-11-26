//! A planning conversation with A2UI widgets in the agent's answers: a
//! decision card, a single choice and a form.
//!
//!   cargo run -p autopilot-chat --example a2ui [-- --capture out.png]

use autopilot_chat::ChatView;
use autopilot_chat::{chat_view, widgets, ChatSource, ChatViewModel, Outcome, SendMode};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::{
    ChatEntry, ChatEntryKind, ChatRole, ComposerSpec,
};
use autopilot_shared::planning::planning_composer;
use autopilot_ui::harness;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, text as type_scale, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, Task, TitlebarOptions,
    Window, WindowBounds, WindowOptions,
};
use std::rc::Rc;

struct Fixed {
    view: ChatViewModel,
    composer: ComposerSpec,
}

impl ChatSource for Fixed {
    fn view(&self) -> &ChatViewModel {
        &self.view
    }
    fn composer(&self) -> &ComposerSpec {
        &self.composer
    }
    fn send(
        &mut self,
        _: String,
        _: Vec<Attachment>,
        _: SendMode,
        _: &mut Context<Self>,
    ) -> Task<Outcome> {
        Task::ready(Ok(None))
    }
    fn decide(&mut self, _: &str, _: &str, _: &mut Context<Self>) -> Task<Outcome> {
        Task::ready(Ok(None))
    }
    fn load_older(&mut self, _: &mut Context<Self>) {}
}

/// The app's root styling around the chat.
struct Root(Entity<ChatView<Fixed>>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .text_size(type_scale::body())
            .child(self.0.clone())
    }
}

const CARD: &str = r#"{"type":"card","title":"Rollout scope","body":"Pilot with two teams first, or go to every account at once.","actions":[{"label":"Choose Pilot"},{"label":"Choose Full rollout"}]}"#;
const CHOICE: &str = r#"{"type":"choice","title":"Review timing","options":[{"label":"Friday review","detail":"Review feedback from the first teams this week"},{"label":"Next-week review","detail":"Allow more time to collect feedback"}],"submit":"Send choice"}"#;
const FORM: &str = r#"{"type":"form","title":"Rollout details","fields":[{"label":"Review priority","kind":"select","options":["Support volume","Error rate","Latency"],"required":true},{"label":"Review notes","placeholder":"Anything we should know"},{"label":"What should we check after launch?","kind":"textarea"}],"submit":"Send rollout details"}"#;

fn entry(key: &str, role: ChatRole, body: String) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        seq: Some(1),
        created_at: "2026-11-26T10:00:00.000Z".into(),
        role,
        kind: ChatEntryKind::Text,
        text: Some(body),
        ..Default::default()
    }
}

fn fence(json: &str) -> String {
    format!("```a2ui\n{json}\n```")
}

fn model() -> ChatViewModel {
    ChatViewModel {
        entries: vec![
            entry("u1", ChatRole::User, "Help me plan the Notes API rollout.".into()),
            entry(
                "a1",
                ChatRole::Agent,
                format!(
                    "Choose the rollout scope, compare the review options, and add any details you want in the plan.\n\n{}",
                    fence(CARD)
                ),
            ),
            entry("a2", ChatRole::Agent, format!("When should we review the first rollout?\n\n{}", fence(CHOICE))),
            entry(
                "a3",
                ChatRole::Agent,
                format!(
                    "Add the priority and anything we should check after launch.\n\n{}\n\nA widget this client cannot show stays readable:\n\n{}",
                    fence(FORM),
                    fence(r#"{"type":"carousel","items":[1,2]}"#)
                ),
            ),
        ],
        ..Default::default()
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(900.), px(1100.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("A2UI widgets".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(
            harness::window_options(&capture, options),
            |window, cx| {
                let view = model();
                let source = cx.new(|_| Fixed {
                    view,
                    composer: planning_composer(),
                });
                let chat = chat_view(
                    source,
                    Rc::new(widgets::builtins()),
                    LinkHandler::new(|_, _| {}),
                    cx,
                );
                cx.new(|cx| {
                    if let Some(request) = capture.request() {
                        harness::capture_after(request, window, cx);
                    }
                    Root(chat)
                })
            },
        );
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}
