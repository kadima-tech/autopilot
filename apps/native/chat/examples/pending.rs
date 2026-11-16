//! The chat with messages sent while the PM works: a queued and a steering
//! message waiting, one that could not be delivered, and delivered messages
//! that say how they waited.
//!
//!   cargo run -p autopilot-chat --example pending [-- --capture out.png]

use autopilot_chat::ChatView;
use autopilot_chat::{chat_view, widgets, ChatSource, ChatViewModel, Outcome, SendMode};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::{
    ChatEntry, ChatEntryKind, ChatRole, ChatTurnState, ComposerSpec, Delivery, DeliveryMode,
    PendingMessage,
};
use autopilot_shared::planning::planning_composer;
use autopilot_ui::harness;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, text as type_scale, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, Task, TitlebarOptions,
    Window, WindowBounds, WindowOptions,
};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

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

fn text(key: &str, role: ChatRole, body: &str, at: &str, delivery: Option<Delivery>) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        seq: Some(1),
        created_at: at.into(),
        role,
        kind: ChatEntryKind::Text,
        text: Some(body.into()),
        delivery,
        ..Default::default()
    }
}

fn pending(
    id: &str,
    body: &str,
    mode: DeliveryMode,
    status: &str,
    error: Option<&str>,
) -> PendingMessage {
    PendingMessage {
        id: id.into(),
        text: body.into(),
        attachments: Vec::new(),
        mode,
        status: status.into(),
        error: error.map(str::to_owned),
        sent_at: "2026-11-14T10:06:00.000Z".into(),
        updated_at: "2026-11-14T10:06:00.000Z".into(),
    }
}

fn model() -> ChatViewModel {
    let pending = vec![
        pending(
            "p1",
            "Stop drafting Q3 — the board meeting moved, focus on the Q4 launch plan instead.",
            DeliveryMode::Steer,
            "pending",
            None,
        ),
        pending(
            "p2",
            "When you're done, list the open design decisions too.",
            DeliveryMode::Queue,
            "pending",
            None,
        ),
        pending(
            "p3",
            "Also re-check the GitHub sync ticket.",
            DeliveryMode::Queue,
            "pending",
            None,
        ),
    ];
    ChatViewModel {
        entries: vec![
            text(
                "u1",
                ChatRole::User,
                "Draft the Q3 release plan.",
                "2026-11-14T10:00:00.000Z",
                None,
            ),
            text(
                "a1",
                ChatRole::Agent,
                "Here is a first cut of the Q3 plan: three outcomes, ordered by dependency…",
                "2026-11-14T10:01:00.000Z",
                None,
            ),
            text(
                "u2",
                ChatRole::User,
                "Add the pricing page to it.",
                "2026-11-14T10:04:00.000Z",
                Some(Delivery {
                    mode: DeliveryMode::Queue,
                    sent_at: "2026-11-14T10:02:00.000Z".into(),
                }),
            ),
            text(
                "a2",
                ChatRole::Agent,
                "Added the pricing page as outcome 4. Drafting the timeline now…",
                "2026-11-14T10:05:00.000Z",
                None,
            ),
        ],
        turn: Some(ChatTurnState {
            id: "t3".into(),
            status: "running".into(),
            adapter: "claude".into(),
            ..Default::default()
        }),
        status: Some("Project manager is working…".into()),
        held: None,
        pending,
        ..Default::default()
    }
}

fn held_model() -> ChatViewModel {
    let pending = vec![
        pending(
            "p2",
            "When you're done, list the open design decisions too.",
            DeliveryMode::Queue,
            "failed",
            Some("No supported PM harness is available."),
        ),
        pending(
            "p3",
            "Also re-check the GitHub sync ticket.",
            DeliveryMode::Queue,
            "pending",
            None,
        ),
    ];
    let mut model = model();
    model.turn = Some(ChatTurnState {
        id: "t3".into(),
        status: "failed".into(),
        adapter: "claude".into(),
        ..Default::default()
    });
    model.status = None;
    model.held = autopilot_shared::chat::held_line(&pending, false, Some("failed"));
    model.pending = pending;
    model
}

fn main() {
    let mut capture: Option<PathBuf> = None;
    let mut held = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--capture" => capture = args.next().map(PathBuf::from),
            "--held" => held = true,
            _ => {}
        }
    }
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(900.), px(860.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Pending messages".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let view = if held { held_model() } else { model() };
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
                    if let Some(path) = capture.clone() {
                        harness::capture_after(path, Duration::from_secs(2), true, window, cx);
                    }
                    Root(chat)
                })
            },
        );
        if window.is_err() {
            cx.quit();
        }
        cx.activate(true);
    });
}
