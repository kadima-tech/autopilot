//! A workstream's Activity with what it waits on pinned as the newest entries, each with the actions of
//! its shared needs-action variant; `--state answered` shows the receipt a decision folds into.
//!
//! cargo run -p autopilot-plugin-engineering --example needs_action_activity [--state open|answered]
//!     [--capture out.png] [--capture-hidden]

use autopilot_chat::{chat_view, ChatSource, ChatViewModel, Outcome, SendMode};
use autopilot_plugin_engineering::pinned_waits;
use autopilot_shared::api::Workstream;
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::choice::choose_decision;
use autopilot_shared::chat::{
    fill_pinned_scopes, workstream_composer, ChatEntry, ChatEntryKind, ChatRole, ChatWidgetData, ComposerSpec,
    WidgetKind,
};
use autopilot_shared::needs_action::entry_key;
use autopilot_ui::harness;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, text as type_scale, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, Task, Window, WindowBounds, WindowOptions,
};
use serde_json::json;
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
    fn send(&mut self, _: String, _: Vec<Attachment>, _: SendMode, _: &mut Context<Self>) -> Task<Outcome> {
        Task::ready(Ok(None))
    }
    fn decide(&mut self, _: &str, _: &str, _: &mut Context<Self>) -> Task<Outcome> {
        Task::ready(Ok(None))
    }
    fn load_older(&mut self, _: &mut Context<Self>) {}
}

fn text(key: &str, role: ChatRole, body: &str) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        role,
        kind: ChatEntryKind::Text,
        text: Some(body.into()),
        ..Default::default()
    }
}

fn approval(key: &str, event: &str, data: serde_json::Value) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        event_type: Some(event.into()),
        widget: Some(ChatWidgetData { kind: WidgetKind::Approval, data }),
        ..Default::default()
    }
}

/// The transcript's request for the choice, which carries the options the pinned card shows.
fn requested() -> ChatEntry {
    approval(
        "e_requested",
        "approval.requested",
        json!({
            "approvalId": "apv_choice", "action": "discovery_choice", "title": "Choose how to solve this ticket",
            "scope": {
                "projectTaskId": "ptask_search", "answerLabel": "Write your own", "constraints": [],
                "options": [
                    { "number": 1, "title": "SQLite FTS5 index", "size": "Small", "changes": "Changes: adds a virtual table kept in step by triggers.",
                      "manual": "No manual steps: nothing is left for a person to do by hand.", "hasManualSteps": false,
                      "repositories": "Repositories: notes-api", "risk": "Risk: index rebuild on first start.", "breaks": null },
                    { "number": 2, "title": "Hosted search service", "size": "Medium", "changes": "Changes: sends notes to a search service on save.",
                      "manual": "You would still do by hand: create the search index and its API key", "hasManualSteps": true,
                      "repositories": "Repositories: notes-api, deploy-config", "risk": "Risk: a new external dependency.", "breaks": null }
                ]
            }
        }),
    )
}

fn workstream() -> Workstream {
    serde_json::from_value(json!({
        "id": "ws_search", "projectTaskId": "ptask_search", "status": "needs_action", "title": "Design: Search experience",
        "latestRun": { "id": "run_2", "status": "failed" },
        "attentions": [
            { "id": "att_choice", "kind": "approval", "action": "approve", "approvalId": "apv_choice",
              "approvalAction": "discovery_choice", "title": "Choose how to solve this ticket",
              "detail": "Discovery found two ways to add full-text search. The run waits for you: choose an approach, or write your own." },
            { "id": "att_push", "kind": "failure", "action": "push", "dedupeKey": "unpushed-refused:abc1234", "severity": "urgent",
              "title": "The forge refused the push from Mac Studio",
              "detail": "Mac Studio holds commits of this workstream that the forge refused (abc1234). Reconnect the forge with an account that can push to the repository, then try the push again." },
            { "id": "att_failed", "kind": "failure", "action": "retry", "dedupeKey": "run-failed:run_2",
              "title": "Run failed", "detail": "Task ptask_search did not complete" }
        ]
    }))
    .expect("workstream")
}

fn model(state: &str) -> ChatViewModel {
    let mut entries = vec![
        text("u1", ChatRole::User, "Search notes by title and body from the notes list, with highlighted matches."),
        text("a1", ChatRole::Agent, "Discovery is done: there are two materially different ways to do this, so the choice is yours."),
        requested(),
    ];
    if state == "answered" {
        entries.push(approval(
            "e_resolved",
            "approval.resolved",
            json!({ "approvalId": "apv_choice", "decision": choose_decision(1) }),
        ));
        entries.push(text("a2", ChatRole::Agent, "Going with option 1, the SQLite FTS5 index."));
        return ChatViewModel { entries, ..Default::default() };
    }
    let (pinned, open_decisions) = pinned_waits(&workstream());
    ChatViewModel { pinned: fill_pinned_scopes(&pinned, &entries), entries, open_decisions, ..Default::default() }
}

struct Root(Entity<autopilot_chat::ChatView<Fixed>>);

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

fn main() {
    let mut state = "open".to_owned();
    let capture = harness::fixture_flags(|arg, value| {
        if arg == "--state" {
            state = value().unwrap_or_default();
        }
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1100.), px(1150.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let state = state.clone();
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            if let Some(request) = capture.request() {
                harness::capture_after(request, window, cx);
            }
            let source = cx.new(|_| Fixed { view: model(&state), composer: workstream_composer() });
            let links = LinkHandler::new(|_, _| {})
                .with_tasks(Default::default(), |_, _| {})
                .with_destinations(|_| {}, |_, _| {})
                .with_settings(|_, _| {});
            let chat = chat_view(source, Rc::new(autopilot_kit::widgets::workstream()), links, cx);
            chat.update(cx, |chat, cx| chat.focus_entry(Some(entry_key("att_choice")), cx));
            cx.new(|_| Root(chat))
        });
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}
