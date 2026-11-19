//! One turn of the transcript with its activity tree open: a command and its
//! output, a read excerpt, an edit's diff, a read that recorded nothing, a
//! call still running and a withheld one, over the status line.
//!
//!   cargo run -p autopilot-chat --example transcript [-- --state working] [--pm] [--capture out.png]
//!
//! `--pm` gives the composer a project manager's bottom row: the harness
//! picker, the autonomy policy and the tool-approval choice.
//!
//! `--state` is one of working, silent, queued, waiting, access, completed,
//! failed, interrupted, recovering, resumed, unavailable, restoring, empty,
//! loading, error. `access` pins an environment write approval.

use autopilot_chat::ChatView;
use autopilot_chat::{
    chat_view, widgets, ChatSource, ChatViewModel, HarnessChoice, Outcome, PolicyControl, SendMode,
};
use autopilot_shared::api::{AccountState, Harness, HarnessModel, HarnessProfile, ModelCatalog};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::bug_report::iso_from_millis;
use autopilot_shared::chat::{
    turn_status, workstream_composer, ChatActivity, ChatEntry, ChatEntryKind, ChatRole,
    ChatTurnState, ChatWidgetData, ComposerSpec, WidgetKind,
};
use autopilot_shared::harness::{
    HarnessPolicy, HarnessSelection, InstanceChoice, PickerContext, PickerSpec,
};
use autopilot_shared::planning::{AUTONOMY, AUTONOMY_HINT};
use autopilot_shared::present::now_seconds;
use autopilot_ui::harness;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, text as type_scale, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, Task, TitlebarOptions,
    Window, WindowBounds, WindowOptions,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const TURN: &str = "t1";
const BURST: &str = "activity:t1:3";

struct Fixed {
    view: ChatViewModel,
    composer: ComposerSpec,
    /// The fleet a project manager's composer picks from; `None` leaves the
    /// composer without its bottom-row controls.
    fleet: Option<Vec<Harness>>,
}

fn ready(id: &str, name: &str, models: &[(&str, &str)]) -> Harness {
    Harness {
        id: id.into(),
        name: name.into(),
        installed: true,
        status: "ready".into(),
        adapter: Some(id.into()),
        profiles: vec![HarnessProfile {
            id: format!("prof_{id}"),
            name: "work".into(),
            account: Some(AccountState {
                kind: "vault".into(),
                status: "ready".into(),
            }),
            ..Default::default()
        }],
        models: Some(ModelCatalog {
            status: "ok".into(),
            models: models
                .iter()
                .map(|(id, label)| HarnessModel {
                    id: (*id).into(),
                    label: (*label).into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn fleet() -> Vec<Harness> {
    vec![
        ready(
            "claude",
            "Claude Code",
            &[("opus", "Opus 5.5"), ("fable", "Fable 5.2"), ("haiku", "Haiku 4.5")],
        ),
        ready("codex", "Codex", &[("gpt-5", "GPT-5")]),
    ]
}

impl ChatSource for Fixed {
    fn view(&self) -> &ChatViewModel {
        &self.view
    }
    fn composer(&self) -> &ComposerSpec {
        &self.composer
    }
    fn harness(&self, _: &App) -> Option<HarnessChoice> {
        let harnesses = self.fleet.as_ref()?;
        let (policy, spec) = (HarnessPolicy::default(), PickerSpec::chat());
        let ctx = PickerContext {
            harnesses,
            runtimes: &[],
            policy: &policy,
            spec: &spec,
            now: now_seconds(),
        };
        let selection =
            HarnessSelection::new(InstanceChoice::Instance("claude:prof_claude".into()), "opus");
        Some(HarnessChoice {
            view: selection.view(&ctx),
            fixed: None,
        })
    }
    fn auto_approve(&self, _: &App) -> Option<bool> {
        self.fleet.as_ref().map(|_| true)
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

/// `seconds` before now, as the control plane writes times.
fn ago(seconds: i64) -> String {
    iso_from_millis((now_seconds() - seconds) * 1000)
}

fn text(key: &str, role: ChatRole, body: &str, age: i64) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        turn_id: Some(TURN.into()),
        created_at: ago(age),
        role,
        kind: ChatEntryKind::Text,
        text: Some(body.into()),
        ..Default::default()
    }
}

fn call(key: &str, age: i64, data: Value) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        turn_id: Some(TURN.into()),
        created_at: ago(age),
        role: ChatRole::Agent,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::ToolCall,
            data,
        }),
        ..Default::default()
    }
}

const DIFF: &str = "--- a/docs/conversation-preview.html
+++ b/docs/conversation-preview.html
@@ -12,3 +12,4 @@
 <div class=\"status\">
-  <span>Working</span>
+  <span>Working · inspecting conversation</span>
+  <time>1m 24s</time>
 </div>";

const EXCERPT: &str = "let nested = ctx.nested();
div()
    .flex_1()
    .min_w_0()
    .flex()
    .flex_col()
    .gap(px(4.))
    .child(head)";

fn calls(newest: i64, extra: bool) -> Vec<ChatEntry> {
    let mut calls = vec![
        call(
            "bash",
            newest + 40,
            json!({ "name": "Bash", "ok": true, "status": "completed", "content": "recorded",
                "durationMs": 8000, "exitCode": 0, "intent": "inspect conversation widgets",
                "command": "rg -n 'Activity|DiffSummary' apps/native/chat/src/widgets",
                "output": "activity.rs:10: pub struct Activity;\ndiff.rs:15: pub struct DiffSummary" }),
        ),
        call(
            "read",
            newest + 30,
            json!({ "name": "Read", "ok": true, "status": "completed", "content": "recorded",
                "durationMs": 2000, "intent": "activity.rs", "output": EXCERPT,
                "range": { "start": 84, "end": 91 } }),
        ),
        call(
            "write",
            newest + 20,
            json!({ "name": "Write", "ok": true, "status": "completed", "content": "recorded",
                "intent": "conversation-preview.html",
                "edit": { "path": "docs/conversation-preview.html", "additions": 2,
                    "deletions": 1, "diff": DIFF } }),
        ),
        call(
            "missing",
            newest,
            json!({ "name": "Read", "ok": true, "status": "completed", "content": "missing",
                "intent": "composer.rs" }),
        ),
    ];
    if extra {
        calls.extend([
            call(
                "failed",
                newest,
                json!({ "name": "Bash", "ok": false, "status": "completed", "content": "recorded",
                    "durationMs": 3000, "exitCode": 1, "intent": "run the chat tests",
                    "command": "cargo test -p autopilot-chat",
                    "output": "line of test output\n".repeat(3200) }),
            ),
            call(
                "withheld",
                newest,
                json!({ "name": "Grep", "ok": true, "status": "completed", "content": "withheld",
                    "durationMs": 1000 }),
            ),
            call(
                "running",
                newest,
                json!({ "name": "Bash", "ok": true, "status": "started", "content": "missing",
                    "intent": "build the app", "command": "cargo build -p autopilot-engineering" }),
            ),
        ]);
    }
    calls
}

/// One write an agent asks to make to an environment: its own two actions, and
/// the line that says no auto-approve setting decides it.
fn write_approval() -> ChatEntry {
    ChatEntry {
        key: "apv_write".into(),
        turn_id: Some(TURN.into()),
        created_at: ago(5),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({
                "approvalId": "apv_write",
                "action": "access_write",
                "title": "Approve one write",
                "detail": "Environment: Kadima Tech / canvas-ai / Production\nAgent identity: autopilot-canvas-ai-production-readiness\nGrant: gnt_042 · Read access retained\n\nTarget: readiness/access-proof\nOperation: Set the proof marker to verified once.",
                "scope": {
                    "approveLabel": "Approve one write",
                    "declineLabel": "Decline write",
                    "alwaysAsk": true
                }
            }),
        }),
        ..Default::default()
    }
}

fn model(state: &str) -> ChatViewModel {
    if matches!(state, "empty" | "loading" | "error") {
        return ChatViewModel {
            loading: state == "loading",
            error: (state == "error").then(|| "The control plane did not answer.".to_owned()),
            ..Default::default()
        };
    }
    let (status, newest) = match state {
        "silent" => ("running", 132),
        "queued" => ("queued", 12),
        "waiting" | "access" => ("pending_approval", 12),
        "completed" => ("completed", 0),
        "failed" => ("failed", 0),
        "interrupted" => ("cancelled", 0),
        "recovering" => ("recovering", 0),
        "resumed" => ("leased", 0),
        _ => ("running", 12),
    };
    let live = status == "running";
    let entries = calls(newest, state == "all");
    let burst = ChatEntry {
        key: BURST.into(),
        turn_id: Some(TURN.into()),
        created_at: ago(newest + 50),
        role: ChatRole::Agent,
        kind: ChatEntryKind::Activity,
        activity: Some(Box::new(ChatActivity {
            label: "Inspect conversation".into(),
            events: entries.len() as i64,
            live,
            entries,
            ..Default::default()
        })),
        ..Default::default()
    };
    let mut entries = vec![
        text(
            "u1",
            ChatRole::User,
            "Make ongoing work clear, with inspectable commands, read sections and diffs.",
            newest + 72,
        ),
        text(
            "a1",
            ChatRole::Agent,
            "I’ll inspect the existing conversation widgets and keep the Quiet-tray in place.",
            newest + 60,
        ),
        burst,
    ];
    // The recovery states show the interruption and the resume in the same
    // transcript, which is the evidence the control plane records.
    if matches!(state, "recovering" | "resumed") {
        entries.push(ChatEntry {
            key: "run-recovery".into(),
            turn_id: Some(TURN.into()),
            created_at: ago(1),
            role: ChatRole::System,
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData {
                kind: WidgetKind::RunStatus,
                data: json!({
                    "status": state,
                    "reason": if state == "recovering" {
                        "control plane restarted while this run was in flight"
                    } else {
                        "Resumed on the same worker after an interruption; continuing from commit 1a2b3c4d5e6f."
                    },
                    "safePoint": "commit 1a2b3c4d5e6f",
                }),
            }),
            ..Default::default()
        });
    }
    let turn = ChatTurnState {
        id: TURN.into(),
        status: status.into(),
        adapter: "claude".into(),
        ..Default::default()
    };
    let (pinned, open_decisions) = if state == "access" {
        (vec![write_approval()], ["apv_write".to_owned()].into_iter().collect())
    } else {
        Default::default()
    };
    ChatViewModel {
        turn_status: turn_status(&turn, &entries, false),
        pinned,
        open_decisions,
        entries,
        turn: Some(turn),
        refreshing: state == "restoring",
        error: (state == "unavailable").then(|| "The control plane did not answer.".to_owned()),
        ..Default::default()
    }
}

fn main() {
    let mut capture: Option<PathBuf> = None;
    let mut state = "working".to_owned();
    let mut collapsed = false;
    let mut pm = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--capture" => capture = args.next().map(PathBuf::from),
            "--state" => state = args.next().unwrap_or_default(),
            "--collapsed" => collapsed = true,
            "--pm" => pm = true,
            _ => {}
        }
    }
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(900.), px(1180.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Nested activity tree".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let source = cx.new(|_| Fixed {
                    view: model(&state),
                    composer: workstream_composer(),
                    fleet: pm.then(fleet),
                });
                let chat = chat_view(
                    source,
                    Rc::new(widgets::builtins()),
                    LinkHandler::new(|_, _| {}),
                    cx,
                );
                if pm {
                    let policy = PolicyControl {
                        labels: AUTONOMY.iter().map(|(_, label)| (*label).into()).collect(),
                        tooltip: AUTONOMY_HINT.into(),
                        selected: Some(2),
                        on_select: Rc::new(|_, _, _| {}),
                    };
                    chat.update(cx, |chat, cx| chat.set_policy(Some(policy), cx));
                }
                if !collapsed {
                    let open = [BURST, "bash", "read", "write", "missing", "failed", "running"];
                    chat.update(cx, |chat, cx| {
                        chat.expand(open.iter().map(|key| (*key).to_owned()), cx)
                    });
                }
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
