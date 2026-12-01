//! A planning conversation with A2UI v1.0 surfaces in the agent's answers: a
//! decision card, a choice, a form and the rest of the basic catalog.
//!
//!   cargo run -p autopilot-chat --example a2ui [-- --capture out.png] [--picker] [--answered] [--transcript conversation.json]
//!
//! `--transcript conversation.json` draws a recorded conversation instead: a
//! JSON array of `{"role": "user" | "agent", "text": "…"}`, such as a real
//! agent's answers to the `ui.a2ui` instructions.

use autopilot_shared::chat::a2ui::BASIC_CATALOG_ID;
use serde_json::{json, Value};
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
    div, prelude::*, px, size, AnyView, App, Application, Bounds, Context, Task, TitlebarOptions,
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

/// The app's root styling around the chat, or around the launch kit alone
/// with its date picker open (`--picker`).
struct Root(AnyView);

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

/// A view with room around it.
struct Padded(AnyView);

impl Render for Padded {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().p(px(24.)).child(self.0.clone())
    }
}

/// A fenced block of A2UI v1.0 messages, as an agent writes it.
fn fence(messages: Value) -> String {
    format!("```a2ui\n{}\n```", serde_json::to_string_pretty(&messages).unwrap_or_default())
}

fn text(id: &str, text: &str) -> Value {
    json!({"id": id, "component": "Text", "text": text})
}

fn button(id: &str, label_id: &str, label: &str, primary: bool, action: Value, checks: Value) -> Vec<Value> {
    vec![
        text(label_id, label),
        json!({"id": id, "component": "Button", "child": label_id, "action": action,
            "variant": if primary { "primary" } else { "default" }, "@checks": checks}),
    ]
}

fn create(id: &str, components: Vec<Value>, data: Value) -> Value {
    json!({"version": "1.0", "createSurface": {"surfaceId": id, "catalogId": BASIC_CATALOG_ID,
        "components": components, "dataModel": data}})
}

/// A decision card: one button per decision.
fn scope_surface() -> String {
    let event = |name: &str, said: &str| json!({"event": {"name": name, "userMessage": said}});
    let mut components = vec![
        json!({"id": "root", "component": "Card", "child": "col"}),
        json!({"id": "col", "component": "Column", "children": ["title", "body", "buttons"]}),
        text("title", "**Rollout scope**"),
        text("body", "Pilot with two teams first, or go to every account at once."),
        json!({"id": "buttons", "component": "Row", "children": ["pilot", "full"]}),
    ];
    components.extend(button("pilot", "pilot_t", "Choose Pilot", true, event("choose_pilot", "Chose Pilot"), json!([])));
    components.extend(button("full", "full_t", "Choose Full rollout", false, event("choose_full", "Chose Full rollout"), json!([])));
    fence(json!([create("rollout_scope", components, json!({}))]))
}

/// A choice: pick one, then send. The button is disabled until a pick.
fn timing_surface() -> String {
    let required = json!([{"condition": {"@call": "required", "args": {"value": {"@path": "/when"}}}, "message": "Choose a review time first."}]);
    let action = json!({"event": {"name": "choose_review", "userMessage": {"@call": "formatString", "args": {"value": "Chose ${/when/0}"}},
        "context": {"when": {"@path": "/when"}}}});
    let mut components = vec![
        json!({"id": "root", "component": "Card", "child": "col"}),
        json!({"id": "col", "component": "Column", "children": ["title", "pick", "go"]}),
        text("title", "**Review timing**"),
        json!({"id": "pick", "component": "ChoicePicker", "options": [
            {"label": "Friday review", "value": "Friday review"},
            {"label": "Next-week review", "value": "Next-week review"}],
            "value": {"@path": "/when"}}),
    ];
    components.extend(button("go", "go_t", "Send choice", true, action, required));
    fence(json!([create("review_timing", components, json!({"when": []}))]))
}

/// A form: bound fields, checks, and the data model in the action's context.
fn details_surface() -> String {
    let checks = json!([{"condition": {"@call": "required", "args": {"value": {"@path": "/details/priority"}}}, "message": "Pick a review priority."}]);
    let action = json!({"event": {"name": "send_rollout_details", "userMessage": "Sent rollout details",
        "context": {"details": {"@path": "/details"}}}});
    let mut components = vec![
        json!({"id": "root", "component": "Card", "child": "col"}),
        json!({"id": "col", "component": "Column", "children": ["title", "priority", "notes", "after", "go"]}),
        text("title", "**Rollout details**"),
        json!({"id": "priority", "component": "ChoicePicker", "label": "Review priority", "displayStyle": "chips",
            "options": [{"label": "Support volume", "value": "support"}, {"label": "Error rate", "value": "errors"}, {"label": "Latency", "value": "latency"}],
            "value": {"@path": "/details/priority"}}),
        json!({"id": "notes", "component": "TextField", "label": "Review notes", "placeholder": "Anything we should know",
            "value": {"@path": "/details/notes"}}),
        json!({"id": "after", "component": "TextField", "label": "What should we check after launch?", "variant": "longText",
            "value": {"@path": "/details/after"}}),
    ];
    components.extend(button("go", "go_t", "Send rollout details", true, action, checks));
    fence(json!([create("rollout_details", components, json!({"details": {"priority": [], "notes": "", "after": ""}}))]))
}

/// The rest of the catalog: a template list, tabs, a slider, a checkbox, a
/// date, icons and a divider, bound to one data model.
fn catalog_surface() -> String {
    let components = vec![
        json!({"id": "root", "component": "Card", "child": "tabs"}),
        json!({"id": "tabs", "component": "Tabs", "tabs": [
            {"title": "Teams", "child": "teams"}, {"title": "Settings", "child": "settings"}]}),
        json!({"id": "teams", "component": "Column", "children": ["heading", "list"]}),
        json!({"id": "heading", "component": "Row", "justify": "spaceBetween", "align": "center", "children": ["h_text", "h_count"]}),
        text("h_text", "**Pilot teams**"),
        json!({"id": "h_count", "component": "Text", "variant": "caption", "text": {"@call": "pluralize", "args": {
            "value": {"@call": "formatNumber", "args": {"value": 2}}, "one": "1 team", "other": "2 teams"}}}),
        json!({"id": "list", "component": "List", "children": {"componentId": "team", "path": "/teams"}}),
        json!({"id": "team", "component": "Row", "align": "center", "children": ["rank", "name", "spacer", "members"]}),
        json!({"id": "rank", "component": "Text", "text": {"@call": "formatString", "args": {"value": "${@index(offset: 1)}."}}}),
        json!({"id": "name", "component": "Text", "text": {"@path": "name"}}),
        json!({"id": "spacer", "component": "Divider", "axis": "vertical"}),
        json!({"id": "members", "component": "Text", "variant": "caption", "text": {"@call": "formatString", "args": {
            "value": "${members} people, since ${formatDate(value: ${since}, format: 'MMM d, yyyy')}"}}}),
        json!({"id": "settings", "component": "Column", "children": ["notify", "budget", "budget_label", "launch"]}),
        json!({"id": "notify", "component": "CheckBox", "label": "Notify the teams at launch", "value": {"@path": "/settings/notify"}}),
        json!({"id": "budget", "component": "Slider", "label": "Rollout budget (in thousands)", "min": 0, "max": 50, "steps": 10, "value": {"@path": "/settings/budget"}}),
        json!({"id": "budget_label", "component": "Text", "variant": "caption", "text": {"@call": "formatString", "args": {
            "value": "Budget: ${formatCurrency(value: ${/settings/budget}, currency: 'USD', decimals: 0)}k"}}}),
        json!({"id": "launch", "component": "DateTimeInput", "label": "Launch date", "enableDate": true, "value": {"@path": "/settings/launch"}}),
    ];
    let data = json!({
        "teams": [{"name": "Billing", "members": 8, "since": "2026-02-03"}, {"name": "Support", "members": 12, "since": "2026-04-18"}],
        "settings": {"notify": true, "budget": 20, "launch": "2026-12-01"}
    });
    fence(json!([create("rollout_catalog", components, data)]))
}

/// Media, icons, a date-and-time picker and locale formatting.
fn media_surface() -> String {
    const MEDIA: &str = "https://interactive-examples.mdn.mozilla.net/media";
    let icon = |id: &str, name: &str| json!({"id": id, "component": "Icon", "name": name});
    let components = vec![
        json!({"id": "root", "component": "Card", "child": "col"}),
        json!({"id": "col", "component": "Column", "children": ["title", "top", "video", "audio", "icons", "when", "summary", "actions"]}),
        text("title", "**Launch kit**"),
        json!({"id": "top", "component": "Row", "align": "center", "children": ["photo", "facts"]}),
        json!({"id": "photo", "component": "Image", "url": format!("{MEDIA}/cc0-images/grapefruit-slice-332-332.jpg"),
            "description": "Launch artwork", "variant": "smallFeature", "fit": "cover"}),
        json!({"id": "facts", "component": "Text", "text": {"@call": "formatString", "args": {"value":
            "Kick-off ${formatDate(value: ${/kickoff}, format: 'EEEE d MMMM, HH:mm')} · budget ${formatCurrency(value: ${/budget}, currency: 'EUR')} · ${formatNumber(value: ${/reach})} accounts"}}}),
        json!({"id": "video", "component": "Video", "url": format!("{MEDIA}/cc0-videos/flower.mp4"),
            "posterUrl": format!("{MEDIA}/cc0-images/grapefruit-slice-332-332.jpg")}),
        json!({"id": "audio", "component": "AudioPlayer", "url": format!("{MEDIA}/cc0-audio/t-rex-roar.mp3"), "description": "Launch jingle"}),
        json!({"id": "icons", "component": "Row", "align": "center", "children": ["i1", "i2", "i3", "i4", "i5", "i6", "i7", "i8"]}),
        icon("i1", "calendarToday"), icon("i2", "mail"), icon("i3", "star"), icon("i4", "starHalf"),
        icon("i5", "locationOn"), icon("i6", "notifications"), icon("i7", "shoppingCart"),
        json!({"id": "i8", "component": "Icon", "name": {"svgPath": "M12 2 2 22h20L12 2zm0 5 6.5 13h-13L12 7z"}}),
        json!({"id": "when", "component": "DateTimeInput", "label": "Go-live", "enableDate": true, "enableTime": true,
            "min": "2026-11-01", "value": {"@path": "/golive"}}),
        json!({"id": "summary", "component": "Text", "variant": "caption", "text": {"@call": "formatString", "args": {"value":
            "Goes live ${formatDate(value: ${/golive}, format: 'EEE d MMM yyyy, h:mm a')}"}}}),
        json!({"id": "actions", "component": "Row", "children": ["share", "save"]}),
        json!({"id": "share_row", "component": "Row", "children": ["share_i", "share_t"]}),
        icon("share_i", "share"),
        text("share_t", "Share"),
        json!({"id": "share", "component": "Button", "child": "share_row", "action": {"event": {"name": "share"}}}),
        icon("save_i", "favorite"),
        json!({"id": "save", "component": "Button", "variant": "borderless", "child": "save_i", "action": {"event": {"name": "save"}}}),
    ];
    let data = json!({"kickoff": "2026-12-01T09:30:00Z", "budget": 12500.5, "reach": 1234567, "golive": "2026-12-03T14:00:00"});
    fence(json!([create("launch_kit", components, data)]))
}

/// A later message changing an earlier surface, and one that is not valid.
fn update_message() -> String {
    fence(json!([
        {"version": "1.0", "updateDataModel": {"surfaceId": "rollout_catalog", "path": "/settings/budget", "value": 30}}
    ]))
}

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

fn model() -> ChatViewModel {
    ChatViewModel {
        entries: vec![
            entry("u1", ChatRole::User, "Help me plan the Notes API rollout.".into()),
            entry(
                "a1",
                ChatRole::Agent,
                format!("Choose the rollout scope, compare the review options, and add any details you want in the plan.\n\n{}", scope_surface()),
            ),
            entry("a2", ChatRole::Agent, format!("When should we review the first rollout?\n\n{}", timing_surface())),
            entry(
                "u2",
                ChatRole::User,
                autopilot_shared::chat::a2ui::transport::outbound(
                    "",
                    &[json!({"version": "1.0", "action": {"name": "choose_pilot", "userMessage": "Chose Pilot",
                        "surfaceId": "rollout_scope", "sourceComponentId": "pilot", "timestamp": "2026-11-26T10:01:00Z", "context": {}}})],
                    None,
                ),
            ),
            entry("a3", ChatRole::Agent, format!("Add the priority and anything we should check after launch.\n\n{}", details_surface())),
            entry("a4", ChatRole::Agent, format!("The whole basic catalog, bound to one data model:\n\n{}\n\nI raised the budget:\n\n{}\n\nA message this renderer cannot read stays visible:\n\n{}",
                catalog_surface(), update_message(), fence(json!([{"version": "1.0", "carousel": {"items": [1, 2]}}])))),
            entry("a5", ChatRole::Agent, format!("Here is the launch kit:\n\n{}", media_surface())),
        ],
        ..Default::default()
    }
}

/// A recorded conversation, from `--transcript`.
fn transcript(path: &str) -> ChatViewModel {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|error| panic!("could not read {path}: {error}"));
    let messages: Vec<Value> = serde_json::from_str(&raw).unwrap_or_else(|error| panic!("{path} is not a JSON array: {error}"));
    let entries = messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let role = if message["role"] == "user" { ChatRole::User } else { ChatRole::Agent };
            entry(&format!("t{index}"), role, message["text"].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    ChatViewModel { entries, ..Default::default() }
}

fn main() {
    let mut picker = false;
    let mut answered = false;
    let mut recorded: Option<String> = None;
    let capture = harness::fixture_flags(|arg, next| match arg {
        "--picker" => picker = true,
        "--answered" => answered = true,
        "--transcript" => recorded = next(),
        _ => {}
    });
    autopilot_ui::locale::init();
    Application::new()
        .with_assets(autopilot_ui::icons::Assets)
        .with_http_client(autopilot_ui::web_client::WebClient::new())
        .run(move |cx: &mut App| {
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
                let shown: AnyView = if picker || answered {
                    let store = widgets::A2uiStore::default();
                    let text = media_surface();
                    store.sync([autopilot_shared::chat::a2ui::Entry { key: "a5", text: &text }], cx);
                    let reply: widgets::Reply = Rc::new(|_, _, _| {});
                    let view = store.view("launch_kit", &reply, &LinkHandler::new(|_, _| {}), cx);
                    if answered {
                        let action = json!({"version": "1.0", "action": {"name": "choose_review", "userMessage": "Chose Friday review",
                            "surfaceId": "launch_kit", "sourceComponentId": "x", "timestamp": "2026-12-01T00:00:00Z", "context": {}}});
                        let reply = autopilot_shared::chat::a2ui::transport::outbound("", &[action], None);
                        store.sync_answers([reply.as_str()], cx);
                    } else {
                        view.update(cx, |view, cx| view.open_picker("when", cx));
                    }
                    cx.new(|_| Padded(view.into())).into()
                } else {
                    let source = cx.new(|_| Fixed {
                        view: recorded.as_deref().map_or_else(model, transcript),
                        composer: planning_composer(),
                    });
                    chat_view(source, Rc::new(widgets::builtins()), LinkHandler::new(|_, _| {}), cx).into()
                };
                cx.new(|cx| {
                    if let Some(request) = capture.request() {
                        harness::capture_after(request, window, cx);
                    }
                    Root(shown)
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
