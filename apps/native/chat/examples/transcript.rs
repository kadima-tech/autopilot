//! One turn of the transcript with its activity tree open: a command and its
//! output, a read excerpt, an edit's diff, a read that recorded nothing, a
//! call still running and a withheld one, over the status line.
//!
//!   cargo run -p autopilot-chat --example transcript [-- --state working] [--pm] [--capture out.png]
//!
//! `--capture-hidden` captures without ever showing the window.
//!
//! `--pm` gives the composer a project manager's bottom row: the harness
//! picker, the autonomy policy and the tool-approval choice.
//!
//! `--returned-draft` writes a draft into the composer, drops that chat as a
//! host does when the user opens another screen, and shows a new chat on the
//! same conversation: the composer starts with the kept draft.
//!
//! `--state` is one of working, started, queued, waiting, access, completed,
//! failed, interrupted, recovering, resumed, unavailable, restoring, empty,
//! loading, error. `access` pins an environment write approval; `github` an
//! approval-gated GitHub operation; `credential-file` a run asking for one
//! credential to be written into a file of its checkout. `investigate` pins an investigation
//! command approval and `investigate-target` a proposed target;
//! `investigate-login` asks for the first use of one of the user's logins
//! and `investigate-write` for one write to a live system through it.
//! `discovery-access` pins the access a blocked discovery asks for while its
//! run waits, and `discovery-answer` shows the composer answering it.
//! `discovery-choice` pins discovery's choice of approach: the options it
//! found, each with what it leaves by hand, while the run waits for the user.
//! `commit-limit` is a failed run refused for committing more files than the
//! per-run limit, pinning the approval to commit it anyway.
//! `agent-thread` is the Head of Product's conversation after it asked two
//! PMs a question: one line per exchange, the answered one opened on its
//! agent-to-agent thread, and the Head of Product's instruction as a PM's
//! conversation shows it, labelled with its sender. `streamed` is a Grok
//! answer streamed word by word, stored as one row per word, projected by
//! the contracts' chat projection: one message. `review-run` is a review
//! node's step after its run, its agent turns and the workflow event it sent;
//! `review-run-older` the same run from before node runs kept their turns,
//! and `review-run-never` a step no agent took.

use autopilot_chat::ChatView;
use autopilot_chat::{
    chat_view, widgets, ChatSource, ChatViewModel, HarnessChoice, Outcome, PolicyControl, SendMode,
};
use autopilot_shared::api::{AccountState, Harness, HarnessModel, HarnessProfile, ModelCatalog};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::bug_report::iso_from_millis;
use autopilot_shared::chat::{
    turn_status, workstream_composer, ChatActivity, ChatEntry, ChatEntryKind, ChatRef, ChatRole,
    ChatTurnState, ChatWidgetData, ComposerSpec, WidgetKind,
};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::harness::{
    HarnessPolicy, HarnessSelection, InstanceChoice, PickerContext, PickerSpec,
};
use autopilot_shared::planning::{AUTONOMY, AUTONOMY_HINT};
use autopilot_shared::present::now_seconds;
use autopilot_shared::refs::{RefDirectory, Reference};
use autopilot_ui::harness;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, text as type_scale, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, Task, TitlebarOptions,
    Window, WindowBounds, WindowOptions,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

const TURN: &str = "t1";
const BURST: &str = "activity:t1:3";
const USER_TEXT: &str = "Make ongoing work clear.\n\n\
### Original objective\n\n\
Deliver [the pull request](https://example.com/pr/436) from the transcript: every reference works \
and Markdown stays inside its own message. Keep the Quiet-tray in place and do not change the \
shared chat renderer twice.\n\n\
### What the agent reported\n\n\
- The previous run left the branch `agent/gh-436` targeting main.\n\
- The fenced code in this request belongs to the user, not to the agent below.\n\n\
```\ncode that belongs to the user\n```\n";

const ANSWER_TEXT: &str = "I'll start with discovery: reading the guide and the chat code.\n\n\
### Findings\n\n\
1. The transcript is one row per entry.\n\
2. Each message owns its background.\n\n\
```rust\n\
fn main() {\n\
    println!(\"the code stays in the answer\");\n\
}\n\
```\n\n\
Next I'll write the regression test.\n\n\
### References\n\n\
- Ticket `ptask_e6b7833df3`, delegated as **ws_40d8bfa532**\n\
- Its latest run: `run_00000000b2`\n\
- The proposal paction_0a1b2c3d4e came from note `pnote_3580a4c83a`\n\
- An archived one that is gone: `ws_ffffffffff`\n\
- To read it yourself: `autopilot task show ptask_e6b7833df3`";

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
    fn draft_key(&self) -> Option<ChatRef> {
        Some(ChatRef {
            id: "ws_fixture".into(),
            ..Default::default()
        })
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

/// The unsent text `--returned-draft` leaves in the composer.
const RETURNED_DRAFT: &str = "Before you merge, also check the narrow layout — \
I was halfway through writing this when I opened the board.";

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
                "detail": "Environment: Acme / storefront / Production\nAgent identity: autopilot-storefront-production-readiness\nGrant: gnt_042 · Read access retained\n\nTarget: readiness/access-proof\nOperation: Set the proof marker to verified once.",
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

/// A run asking for one credential from the project credential store to be
/// written into a file of its checkout: the credential, the file and the run,
/// worded as the control plane words it.
fn credential_file_approval() -> ChatEntry {
    use autopilot_contracts::credential_files::{
        credential_file_approval_detail, CredentialFileRequest, CREDENTIAL_FILE_ACTION, CREDENTIAL_FILE_APPROVE, CREDENTIAL_FILE_DECLINE, CREDENTIAL_FILE_TITLE,
    };
    let detail = credential_file_approval_detail(&CredentialFileRequest {
        credential: "CM_IDIN_MERCHANT_TOKEN",
        path: "secrets/idin-merchant.token",
        run_label: "Add the iDIN merchant to checkout",
        run_id: "run_8f3a2c",
        computer: "Build Mac",
        reason: "Encrypt it into deploy/secrets.enc.yaml with sops so the staging deploy can read it",
    });
    ChatEntry {
        key: "apv_credential".into(),
        turn_id: Some(TURN.into()),
        created_at: ago(5),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({
                "approvalId": "apv_credential",
                "action": CREDENTIAL_FILE_ACTION,
                "title": CREDENTIAL_FILE_TITLE,
                "detail": detail,
                "scope": {
                    "credential": "CM_IDIN_MERCHANT_TOKEN",
                    "path": "secrets/idin-merchant.token",
                    "approveLabel": CREDENTIAL_FILE_APPROVE,
                    "declineLabel": CREDENTIAL_FILE_DECLINE,
                    "alwaysAsk": true,
                    "fullDetail": true
                }
            }),
        }),
        ..Default::default()
    }
}

/// An approval-gated GitHub operation: one call, no "Always allow" and no
/// "Auto-approve all", with the line that says auto-approve does not apply.
fn github_approval() -> ChatEntry {
    ChatEntry {
        key: "apv_github".into(),
        turn_id: Some(TURN.into()),
        created_at: ago(5),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({
                "approvalId": "apv_github",
                "action": "tool",
                "title": "Run `git push --force origin main`",
                "detail": "Rewrite main after the rebase\n\ngit push --force origin main\n\nThis GitHub operation always asks (A force push rewrites published history, which cannot be undone from the run.) Approve allows this one call; Always allow and auto-approve do not apply.",
                "scope": {
                    "tool": "Bash",
                    "rule": null,
                    "alwaysAsk": true,
                    "operation": "git push --force"
                }
            }),
        }),
        ..Default::default()
    }
}

/// An investigation approval beside its command (design G2): `investigate`
/// pins a command with an allowed and an asking part, `investigate-target`
/// the target an agent proposes for an app on the user's computer,
/// `investigate-login` the first use of a login and `investigate-write` a
/// write through it.
fn investigation_approval(variant: &str) -> ChatEntry {
    let (id, data) = if variant == "investigate-login" {
        (
            "apv_login",
            json!({
                "approvalId": "apv_login",
                "action": "investigate_target",
                "title": "Let agents use your gcloud login on Mac Studio",
                "scope": {
                    "target": "gcloud login", "kind": "login", "login": "gcloud", "computer": "Mac Studio", "project": "iam-service",
                    "scope": "Commands that use gcloud",
                    "reaches": ["computer", "project"], "reach": "computer",
                    "approveLabel": "Allow this login", "declineLabel": "Decline", "alwaysAsk": true
                }
            }),
        )
    } else if variant == "investigate-write" {
        (
            "apv_live_write",
            json!({
                "approvalId": "apv_live_write",
                "action": "investigate_command",
                "title": "Approve one write · your gcloud login",
                "scope": {
                    "target": "iam-service (dev)", "computer": "Mac Studio", "project": "iam-service", "mode": "bypass", "modeLabel": "Bypass mode",
                    "command": "gcloud run jobs execute migrate --region europe-west1",
                    "parts": [
                        { "text": "gcloud run jobs execute migrate --region europe-west1", "decision": "ask", "reason": "Writes to a live system: always asks", "rule": null, "write": true }
                    ],
                    "prefix": null, "prefixLabel": null, "write": true, "logins": ["gcloud"],
                    "reaches": ["computer", "project"], "reach": "computer",
                    "approveLabel": "Yes, this one write", "declineLabel": "No, tell the agent what to do instead", "alwaysAsk": true
                }
            }),
        )
    } else if variant == "investigate-target" {
        (
            "apv_target",
            json!({
                "approvalId": "apv_target",
                "action": "investigate_target",
                "title": "Approve investigation target",
                "scope": {
                    "target": "Desktop app (dev build)", "computer": "Mac Studio", "project": "Autopilot",
                    "scope": "Read the desktop app's logs and data folder while it freezes on project reopen.",
                    "logs": ["~/Library/Logs/Autopilot/app.log"], "dataDir": "~/Library/Application Support/Autopilot",
                    "process": "Autopilot", "port": 3001,
                    "reaches": ["computer", "project"], "approveLabel": "Approve", "declineLabel": "Decline", "alwaysAsk": true
                }
            }),
        )
    } else {
        (
            "apv_command",
            json!({
                "approvalId": "apv_command",
                "action": "investigate_command",
                "title": "Approve a command",
                "scope": {
                    "target": "Desktop app", "computer": "Mac Studio", "project": "Autopilot", "mode": "ask", "modeLabel": "Ask mode",
                    "command": "tail -n 20 app.log && appctl restart",
                    "parts": [
                        { "text": "tail -n 20 app.log", "decision": "allow", "reason": "Read-only command inside the target", "rule": null },
                        { "text": "appctl restart", "decision": "ask", "reason": "Not covered by a rule", "rule": null }
                    ],
                    "prefix": "Run(appctl restart:*)", "prefixLabel": "appctl restart",
                    "reaches": ["computer", "project"], "reach": "computer",
                    "approveLabel": "Yes", "declineLabel": "No, tell the agent what to do instead", "alwaysAsk": true
                }
            }),
        )
    };
    ChatEntry {
        key: id.into(),
        turn_id: Some(TURN.into()),
        created_at: ago(5),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData { kind: WidgetKind::Approval, data }),
        ..Default::default()
    }
}

/// The approval a run refused for committing more files than the per-run
/// limit opens, worded by the contract the control plane uses (PR #835's merge).
fn commit_limit_approval() -> ChatEntry {
    use autopilot_contracts::commit_limit::{CommitLimitRefusal, COMMIT_LIMIT_ACTION};
    let refusal = CommitLimitRefusal {
        files: 1060,
        limit: 1000,
        largest: vec![
            ("apps/native/".into(), 412),
            ("apps/server/".into(), 268),
            ("crates/contracts/".into(), 171),
            ("packages/contracts/".into(), 96),
            ("docs/portal/".into(), 58),
        ],
    };
    ChatEntry {
        key: "apv_commit_limit".into(),
        turn_id: Some(TURN.into()),
        created_at: ago(1),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({
                "approvalId": "apv_commit_limit",
                "action": COMMIT_LIMIT_ACTION,
                "title": refusal.approval_title(),
                "detail": refusal.approval_detail(),
                "scope": { "files": refusal.files, "limit": refusal.limit, "approveLabel": "Commit anyway", "declineLabel": "Keep refused" }
            }),
        }),
        ..Default::default()
    }
}

/// The access request a blocked discovery opens while its run waits: give the
/// access and continue, answer in the composer, or decline.
fn discovery_access() -> ChatEntry {
    ChatEntry {
        key: "apv_access".into(),
        turn_id: Some(TURN.into()),
        created_at: ago(5),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({
                "approvalId": "apv_access",
                "action": "discovery_access",
                "title": "The agent needs access to continue",
                "detail": "The agent needs: Approved investigation access to the affected canvas conversation and harness trace on Sam's MacBook Pro\nThe run waits for you: give the access and continue, or answer with what it should know or do instead.\nIt could not inspect: Affected session full request; Live reproduction on the reported MacBook",
                "scope": {
                    "projectTaskId": "ptask_1",
                    "approveLabel": "I've given the access, continue",
                    "answerLabel": "Answer",
                    "declineLabel": "Decline"
                }
            }),
        }),
        ..Default::default()
    }
}

/// The choice discovery opens when it found materially different approaches:
/// every option inline, one breaking the user's constraint, while the run waits.
fn discovery_choice() -> ChatEntry {
    ChatEntry {
        key: "apv_choice".into(),
        turn_id: Some(TURN.into()),
        created_at: ago(5),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({
                "approvalId": "apv_choice",
                "action": "discovery_choice",
                "title": "Choose how to solve this ticket",
                "detail": "Deploys of iam-service fail with P3009: a migration failed on dev and Prisma refuses to apply newer ones.\nThe run waits for you: choose an approach, or write your own.",
                "scope": {
                    "projectTaskId": "ptask_1",
                    "answerLabel": "Write your own",
                    "approveLabel": "Choose",
                    "declineLabel": null,
                    "constraints": ["No database operations by hand"],
                    "options": [
                        {
                            "number": 1, "title": "No-op migration plus a runbook", "size": "Small",
                            "changes": "Changes: Replaces the failed migration with an empty one and documents the recovery in docs/runbooks/p3009.md.",
                            "manual": "You would still do by hand: Run `prisma migrate resolve --applied 20261101_p3009` against the dev database; Re-run the deploy pipeline",
                            "hasManualSteps": true,
                            "repositories": "Repositories: iam-service",
                            "risk": null,
                            "breaks": "Breaks your constraint: \"No database operations by hand\""
                        },
                        {
                            "number": 2, "title": "Resolve mode in the migration runner", "size": "Medium",
                            "changes": "Changes: Adds a resolve mode the deploy runs before migrating, so a failed migration is settled automatically.",
                            "manual": "No manual steps: nothing is left for a person to do by hand.",
                            "hasManualSteps": false,
                            "repositories": "Repositories: iam-service, migration-runner, deploy-config",
                            "risk": "Risk: Touches the shared migration runner every service deploys with.",
                            "breaks": null
                        }
                    ]
                }
            }),
        }),
        ..Default::default()
    }
}

/// A one-line approval, pinned beside a taller card.
fn short_approval() -> ChatEntry {
    ChatEntry {
        key: "apv_short".into(),
        turn_id: Some(TURN.into()),
        created_at: ago(4),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({ "approvalId": "apv_short", "title": "Discovery blocked · Missing access", "detail": "The agent could not inspect what it needs." }),
        }),
        ..Default::default()
    }
}

/// One agent-to-agent exchange's line, as the API fills it in.
fn agent_line(key: &str, minutes: i64, answerer: &str, status: &str, messages: Value) -> ChatEntry {
    ChatEntry {
        key: key.into(),
        created_at: ago(minutes * 60),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::AgentThread,
            data: json!({
                "threadId": format!("athread_{key}"), "exchangeId": format!("aex_{key}"), "status": status,
                "asker": { "kind": "head_of_product", "name": "Head of Product" },
                "answerer": { "kind": "pm", "name": answerer },
                "messages": messages,
            }),
        }),
        ..Default::default()
    }
}

/// The Head of Product's conversation with two questions out to PMs.
fn agent_thread_model() -> ChatViewModel {
    let hop = json!({ "kind": "head_of_product", "name": "Head of Product" });
    let pm = json!({ "kind": "pm", "name": "Atlas PM" });
    let entries = vec![
        text("u1", ChatRole::User, "Where are we on the Atlas login loop, and is Beacon's billing rework on track?", 9),
        agent_line("atlas", 8, "Atlas PM", "answered", json!([
            { "exchangeId": "aex_atlas", "role": "question", "from": hop, "at": ago(8 * 60), "failed": false,
              "text": "What is the brief for the login redirect fix, and who is on it?" },
            { "exchangeId": "aex_atlas", "role": "reply", "from": pm, "at": ago(5 * 60), "failed": false,
              "text": "Users bounce between login and home because the return URL is dropped on refresh. The fix keeps it in the session; **COR-4262** is in progress with one worker, PR expected today." },
        ])),
        agent_line("beacon", 8, "Beacon PM", "asked", json!([
            { "exchangeId": "aex_beacon", "role": "question", "from": hop, "at": ago(8 * 60), "failed": false,
              "text": "Is the billing page rework still on track for Friday?" },
        ])),
        text("a1", ChatRole::Agent, "Atlas's PM says the login loop fix keeps the return URL in the session; COR-4262 is in progress and a PR is expected today. I asked Beacon's PM about the billing rework and will tell you when it replies.", 4),
        ChatEntry {
            author: Some("Head of Product".into()),
            ..text("u2", ChatRole::User, "Plan the login redirect fix for this week and keep the return URL in the session.", 2)
        },
    ];
    let turn = ChatTurnState { id: TURN.into(), status: "completed".into(), adapter: "claude".into(), ..Default::default() };
    ChatViewModel { turn_status: turn_status(&turn, &entries, false), entries, turn: Some(turn), ..Default::default() }
}

/// What Grok streamed for one answer, a word at a time.
const STREAMED: &str = "The shared rule is in place. Next I will apply it to the planning chat and run the tests.";

/// A Grok run's transcript as the control plane projects it: every growing
/// `partial` message of a word-by-word stream stored as its own row (as
/// history from before the fix holds them), then the closed message, through
/// the contracts' own projection. It reads as one row.
fn streamed_model() -> ChatViewModel {
    use autopilot_contracts::chat::{chat_entries_from_events, ChatEventRow, WorkstreamProjection};
    let row = |seq: i64, kind: &str, payload: Value| ChatEventRow {
        seq,
        kind: kind.into(),
        payload: payload.as_object().cloned().unwrap_or_default(),
        created_at: ago(60 - seq.min(59)),
        turn_id: Some(TURN.into()),
    };
    let mut rows = vec![row(1, "user.message", json!({ "text": "Share the chat rule and apply it everywhere." }))];
    let mut said = String::new();
    for word in STREAMED.split_inclusive(' ') {
        said.push_str(word);
        rows.push(row(rows.len() as i64 + 1, "agent.message", json!({ "text": said, "partial": true })));
    }
    rows.push(row(rows.len() as i64 + 1, "agent.message", json!({ "text": said, "partial": false })));
    let projected = chat_entries_from_events(&WorkstreamProjection, &rows, true);
    let entries: Vec<ChatEntry> =
        serde_json::from_value(serde_json::to_value(projected).expect("entries serialize")).expect("entries read back");
    let turn = ChatTurnState { id: TURN.into(), status: "running".into(), adapter: "grok".into(), ..Default::default() };
    ChatViewModel { turn_status: turn_status(&turn, &entries, false), entries, turn: Some(turn), ..Default::default() }
}

/// A review node's step workstream as the control plane stores it, through
/// the contracts' own workstream projection: `review-run` is a run since node
/// runs keep their agent turns (the event that reached the node, then its
/// turns); `review-run-older` the same run from before they were kept (only
/// its status rows); `review-run-never` a step cancelled before an agent took it.
fn review_run_model(state: &str) -> ChatViewModel {
    use autopilot_contracts::chat::{chat_entries_from_events, ChatEventRow, WorkstreamProjection, AGENT_TURN_TYPES};
    const REVIEW_TURN: &str = "nturn_5d1c0a9e42";
    let row = |seq: i64, kind: &str, payload: Value| ChatEventRow {
        seq,
        kind: kind.into(),
        payload: payload.as_object().cloned().unwrap_or_default(),
        created_at: ago(60 - seq * 4),
        turn_id: AGENT_TURN_TYPES.contains(&kind).then(|| REVIEW_TURN.to_owned()),
    };
    let status = |seq: i64, status: &str, message: &str| {
        let mut payload = json!({ "turnId": REVIEW_TURN, "status": status, "message": message });
        if state == "review-run" {
            payload["recordsTurns"] = json!(true);
        }
        row(seq, "step.status", payload)
    };
    let mut rows = vec![status(1, "queued", "Review queued")];
    if state == "review-run-never" {
        rows.push(status(2, "cancelled", "Review cancelled"));
    } else {
        rows.push(status(2, "running", "Review running"));
        if state == "review-run" {
            rows.extend([
                row(3, "agent.thinking", json!({ "text": "Reading the diff of #12 against the ticket's objective." })),
                row(4, "tool.call", json!({ "callId": "c1", "name": "Read", "args": { "path": "src/client.rs" }, "output": "fn retry(attempts: u32) -> Result<()> {" })),
                row(5, "tool.call", json!({ "callId": "c2", "name": "Bash", "args": { "command": "cargo test -p client retry" }, "output": "test retry_is_bounded ... ok" })),
                row(6, "agent.message", json!({ "text": "Approved: the retry is bounded at three attempts and its test passes." })),
                row(7, "workflow.delivered", json!({
                    "event": "work.state_changed",
                    "from": { "id": "node_review", "title": "Review" },
                    "reached": [{ "id": "node_pm", "title": "Project Lead" }],
                    "message": "Workflow: work.state_changed from Review reached Project Lead",
                })),
            ]);
        }
        rows.push(status(8, "completed", "Review completed"));
    }
    let projected = chat_entries_from_events(&WorkstreamProjection, &rows, false);
    let entries: Vec<ChatEntry> =
        serde_json::from_value(serde_json::to_value(projected).expect("entries serialize")).expect("entries read back");
    let ended = if state == "review-run-never" { "cancelled" } else { "completed" };
    let turn = ChatTurnState { id: REVIEW_TURN.into(), status: ended.into(), adapter: "claude".into(), ..Default::default() };
    ChatViewModel { turn_status: turn_status(&turn, &entries, false), entries, turn: Some(turn), ..Default::default() }
}

fn model(state: &str) -> ChatViewModel {
    if state.starts_with("review-run") {
        return review_run_model(state);
    }
    if state == "agent-thread" {
        return agent_thread_model();
    }
    if state == "streamed" {
        return streamed_model();
    }
    if matches!(state, "empty" | "loading" | "error") {
        return ChatViewModel {
            loading: state == "loading",
            error: (state == "error").then(|| "The control plane did not answer.".to_owned()),
            ..Default::default()
        };
    }
    let (status, newest) = match state {
        "queued" => ("queued", 12),
        "discovery-access" | "discovery-answer" | "discovery-choice" => ("running", 12),
        "waiting" | "access" | "github" | "credential-file" | "investigate" | "investigate-crowded" | "investigate-target" | "investigate-login" | "investigate-write" => ("pending_approval", 12),
        "completed" => ("completed", 0),
        "failed" | "commit-limit" => ("failed", 0),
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
        text("u1", ChatRole::User, USER_TEXT, newest + 72),
        text("a1", ChatRole::Agent, ANSWER_TEXT, newest + 60),
        burst,
    ];
    // Running, with nothing from the agent yet: only the request.
    if state == "started" {
        entries.truncate(1);
    }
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
    } else if state == "credential-file" {
        (vec![credential_file_approval()], ["apv_credential".to_owned()].into_iter().collect())
    } else if state == "github" {
        (vec![github_approval()], ["apv_github".to_owned()].into_iter().collect())
    } else if state == "discovery-choice" {
        // Pinned as the workstream pins it (issue #827): an attention item
        // with no scope, which takes its options from the transcript's request.
        let requested = ChatEntry { event_type: Some("approval.requested".into()), ..discovery_choice() };
        let mut pinned = discovery_choice();
        if let Some(widget) = pinned.widget.as_mut() {
            widget.data["scope"] = json!({ "rule": "" });
        }
        let pinned = autopilot_shared::chat::fill_pinned_scopes(&[pinned], &[requested]);
        (pinned, ["apv_choice".to_owned()].into_iter().collect())
    } else if state == "commit-limit" {
        (vec![commit_limit_approval()], ["apv_commit_limit".to_owned()].into_iter().collect())
    } else if state.starts_with("discovery") {
        (vec![discovery_access()], ["apv_access".to_owned()].into_iter().collect())
    } else if state.starts_with("investigate") {
        let entry = investigation_approval(state);
        let id = entry.key.clone();
        let mut pinned = vec![entry];
        let mut open: std::collections::HashSet<String> = [id].into_iter().collect();
        // Issue #619: a one-line card pinned under the tall approval.
        if state == "investigate-crowded" {
            pinned.push(short_approval());
            open.insert("apv_short".to_owned());
        }
        (pinned, open)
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
    let mut state = "working".to_owned();
    let mut collapsed = false;
    let mut pm = false;
    let mut select = false;
    let mut width = 900.0;
    let mut height = 1180.0;
    let mut top = false;
    let mut returned_draft = false;
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--state" => state = value().unwrap_or_default(),
        "--collapsed" => collapsed = true,
        "--pm" => pm = true,
        "--select" => select = true,
        "--width" => width = value().and_then(|v| v.parse().ok()).unwrap_or(width),
        "--height" => height = value().and_then(|v| v.parse().ok()).unwrap_or(height),
        "--top" => top = true,
        "--returned-draft" => returned_draft = true,
        _ => {}
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Nested activity tree".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(
            harness::window_options(&capture, options),
            |window, cx| {
                let fixed = |cx: &mut App| {
                    cx.new(|_| Fixed {
                        view: model(&state),
                        composer: workstream_composer(),
                        fleet: pm.then(fleet),
                    })
                };
                if returned_draft {
                    let source = fixed(cx);
                    let earlier = chat_view(
                        source,
                        Rc::new(widgets::builtins()),
                        LinkHandler::new(|_, _| {}),
                        cx,
                    );
                    earlier.update(cx, |chat, cx| {
                        chat.set_draft(RETURNED_DRAFT.to_owned(), window, cx)
                    });
                }
                let source = fixed(cx);
                let mut tasks = RefDirectory::default();
                tasks.set(&[ProjectTask {
                    id: "ptask_e6b7833df3".into(),
                    title: "Chat history is readable and every reference works".into(),
                    status: "in_progress".into(),
                    project_id: "p1".into(),
                    ..Default::default()
                }]);
                let tasks = Rc::new(RefCell::new(tasks));
                let links = LinkHandler::new(|url: &str, cx: &mut App| cx.open_url(url))
                    .with_tasks(tasks.clone(), |_, _| {})
                    .with_references(|| {}, |_, _| {})
                    .with_report(|_, _| {});
                // What `GET /api/references` answers for the ids the agent wrote.
                let reference = |id: &str, kind: &str, title: &str| Reference {
                    id: id.into(),
                    kind: kind.into(),
                    project_id: "p1".into(),
                    title: title.into(),
                    status: "running".into(),
                    ..Default::default()
                };
                let asked: Vec<String> = [
                    "ws_40d8bfa532",
                    "run_00000000b2",
                    "paction_0a1b2c3d4e",
                    "pnote_3580a4c83a",
                    "ws_ffffffffff",
                ]
                .map(str::to_owned)
                .to_vec();
                tasks.borrow_mut().answer(
                    &asked,
                    vec![
                        reference("ws_40d8bfa532", "workstream", "Ids in chat show as names"),
                        Reference {
                            workstream_id: Some("ws_40d8bfa532".into()),
                            number: Some(2),
                            ..reference("run_00000000b2", "run", "Ids in chat show as names")
                        },
                        Reference {
                            action: Some(json!({ "kind": "create_task", "title": "Resolve agent ids" })),
                            ..reference("paction_0a1b2c3d4e", "action", "")
                        },
                        reference("pnote_3580a4c83a", "note", "Agent ids still show raw"),
                    ],
                );
                let chat = chat_view(source, Rc::new(widgets::builtins()), links, cx);
                if select {
                    let start = USER_TEXT.find("ongoing").unwrap_or(0);
                    let end = USER_TEXT.find(" clear").unwrap_or(USER_TEXT.len());
                    chat.update(cx, |chat, cx| {
                        chat.select("u1", USER_TEXT.to_owned(), start..end, cx)
                    });
                }
                if top {
                    chat.update(cx, |chat, cx| chat.scroll_to_top(cx));
                }
                if state == "discovery-answer" {
                    let question = autopilot_shared::chat::approval_answer_question("apv_access");
                    chat.update(cx, |chat, cx| chat.answer(question, window, cx));
                }
                if pm {
                    let policy = PolicyControl {
                        labels: AUTONOMY.iter().map(|(_, label)| (*label).into()).collect(),
                        tooltip: AUTONOMY_HINT.into(),
                        selected: Some(2),
                        on_select: Rc::new(|_, _, _| {}),
                    };
                    chat.update(cx, |chat, cx| chat.set_policy(Some(policy), cx));
                }
                if state == "agent-thread" {
                    chat.update(cx, |chat, cx| chat.expand(["atlas".to_owned()], cx));
                } else if state.starts_with("review-run") {
                    // Every activity burst open, with its tool calls.
                    let open: Vec<String> = model(&state)
                        .entries
                        .iter()
                        .flat_map(|entry| {
                            let inner = entry.activity.iter().flat_map(|activity| activity.entries.iter().map(|inner| inner.key.clone()));
                            std::iter::once(entry.key.clone()).chain(inner.collect::<Vec<_>>())
                        })
                        .collect();
                    chat.update(cx, |chat, cx| chat.expand(open, cx));
                } else if !collapsed {
                    let open = [BURST, "bash", "read", "write", "missing", "failed", "running"];
                    chat.update(cx, |chat, cx| {
                        chat.expand(open.iter().map(|key| (*key).to_owned()), cx)
                    });
                }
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
