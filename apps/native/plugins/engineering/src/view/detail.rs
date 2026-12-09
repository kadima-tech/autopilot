//! The workstream detail: its header and actions, the Activity / Changes /
//! Memory tabs, and the writes and reads behind them.

use super::{EngineeringScreen, Tab};
use autopilot_kit::cards::hint;
use crate::backend::WorkstreamBackend;
use autopilot_kit::screen;
use autopilot_kit::screen::section_head;
use autopilot_chat::{ApiChatSource, ChatView};
use autopilot_shared::actions::{self, ActionContext, ActionKind, Command};
use autopilot_shared::branch::{branch_state, kind_badge, BranchMarks, BranchState, ButtonTone};
use autopilot_shared::api::{command_outcome, ChangeRequest, Diff, UsageTotals, Workstream};
use autopilot_shared::images::AttachmentRef;
use autopilot_shared::memory::WorkerMemoryContext;
use autopilot_shared::usage::{workstream_usage, workstream_usage_line, workstream_usage_measured};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_shared::terminal::TerminalScope;
use autopilot_shared::verify;
use autopilot_shared::task_snapshot::{
    ContextAbsent, RunContextSnapshot, SnapshotAttachment, Target, TaskSnapshot, WorkstreamTaskSnapshot,
};
use autopilot_plugin::{intents, Intent};
use autopilot_ui::images::{self, thumbnail};
use autopilot_ui::markdown;
use autopilot_shared::present::{diff_file_entries, keep_diff_file, parse_patch, ParsedDiff};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_shared::investigate::{WatchView, WATCHING};
use autopilot_ui::{
    code_block, diff_row, mono, Banner, Button, ButtonVariant, EmptyNote, ImageViewer, Pill,
    SelectableList, Tag, Tabs,
};
use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, App, ClickEvent, Context, Entity, FontWeight,
    ScrollStrategy, SharedString, Window,
};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

pub(super) enum DiffState {
    Idle,
    Loading,
    Loaded {
        diff: Rc<Diff>,
        parsed: Rc<ParsedDiff>,
    },
    Failed(String),
}

/// The run-start ticket and context the Run tab shows.
pub(super) enum TaskState {
    Idle,
    Loading,
    // The snapshot carries the whole run context; boxing keeps the idle and
    // failed states small.
    Loaded(Box<WorkstreamTaskSnapshot>),
    Failed(String),
}

/// The workstream's recorded usage over all its runs.
pub(super) enum UsageState {
    Idle,
    Loading,
    Loaded(Option<UsageTotals>),
    Failed(String),
}

pub(super) struct Detail {
    pub(super) workstream_id: String,
    pub(super) chat: Entity<ChatView<ApiChatSource>>,
    pub(super) backend: Arc<WorkstreamBackend>,
    pub(super) diff: DiffState,
    /// A refresh is in flight; the last loaded diff stays on screen.
    pub(super) diff_loading: bool,
    /// Something changed since the last load; read again when the tab is open.
    pub(super) diff_stale: bool,
    /// The file the reader chose. Kept across a refresh by path.
    pub(super) diff_file: Option<String>,
    pub(super) task: TaskState,
    /// Recorded usage over every run of this workstream.
    pub(super) usage: UsageState,
    /// The immutable memory snapshot this workstream's latest run started
    /// with. Loaded on demand; `None` means no snapshot (or not loaded yet).
    pub(super) memory: Option<WorkerMemoryContext>,
    pub(super) memory_loading: bool,
    pub(super) memory_error: Option<String>,
    /// The detail's own `/change` read of a linked PR/MR.
    pub(super) change: Option<ChangeRequest>,
    pub(super) change_error: Option<String>,
    /// The write in flight (its button key); one at a time per workstream.
    pub(super) busy: Option<String>,
    pub(super) action_error: Option<String>,
    pub(super) action_note: Option<String>,
    /// What the agent is watching on a computer now, for the watching bar.
    pub(super) watches: Vec<WatchView>,
}

impl Detail {
    pub(super) fn new(
        workstream_id: String,
        chat: Entity<ChatView<ApiChatSource>>,
        backend: Arc<WorkstreamBackend>,
    ) -> Self {
        Self {
            workstream_id,
            chat,
            backend,
            diff: DiffState::Idle,
            diff_loading: false,
            diff_stale: false,
            diff_file: None,
            task: TaskState::Idle,
            usage: UsageState::Idle,
            memory: None,
            memory_loading: false,
            memory_error: None,
            change: None,
            change_error: None,
            busy: None,
            action_error: None,
            action_note: None,
            watches: Vec::new(),
        }
    }

    pub(super) fn source(&self, cx: &App) -> Entity<ApiChatSource> {
        self.chat.read(cx).source().clone()
    }
}

impl EngineeringScreen {
    /* ---------------------------------------------------------------- */
    /* Writes                                                            */
    /* ---------------------------------------------------------------- */

    pub(super) fn load_change(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.selected_workstream() else {
            return;
        };
        let linked = ws.pr_url.is_some() || ws.pr_number.is_some();
        if !linked || !matches!(ws.status.as_str(), "ready_to_merge" | "ready_for_review") {
            return;
        }
        let id = ws.id.clone();
        let request_id = id.clone();
        self.fetch(
            cx,
            move |client| client.change_request(&request_id),
            move |this, result, _| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                match result {
                    Ok(change) => {
                        detail.change = change;
                        detail.change_error = None;
                    }
                    Err(error) => detail.change_error = Some(error.to_string()),
                }
            },
        );
    }

    /// Send one command for the selected workstream and report the outcome
    /// inline. `key` names the button that shows the pending state.
    pub(super) fn run_command(
        &mut self,
        key: impl Into<String>,
        command: Command,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if detail.busy.is_some() {
            return;
        }
        detail.busy = Some(key.into());
        detail.action_error = None;
        detail.action_note = None;
        let id = detail.workstream_id.clone();
        let Command {
            kind,
            payload,
            fallback_error,
        } = command;
        cx.notify();
        self.fetch(
            cx,
            move |client| client.command(kind, payload),
            move |this, result, cx| {
                let ws = this.workstreams.iter().find(|ws| ws.id == id).cloned();
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.busy = None;
                let refused = matches!(&result, Ok(response) if !response.ok);
                match command_outcome(result, &fallback_error) {
                    Ok(result) => {
                        let merged = detail.change.as_ref().is_some_and(|c| c.merged);
                        detail.action_note = ws.as_ref().and_then(|ws| {
                            let noun = actions::change_noun(ws.pr_provider.as_deref());
                            actions::success_note(kind, result.as_ref(), ws, noun, merged)
                        });
                        if matches!(
                            kind,
                            "workstream.markReady"
                                | "workstream.openChange"
                                | "workstream.integrate"
                        ) {
                            this.load_change(cx);
                        }
                    }
                    Err(error) => {
                        detail.action_error = Some(error);
                        if refused && kind == "workstream.integrate" {
                            this.load_change(cx);
                        }
                    }
                }
            },
        );
    }

    pub(super) fn primary(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.selected_workstream().cloned() else {
            return;
        };
        let Some(action) = self.primary_action(&ws) else {
            return;
        };
        if action.disabled {
            if let Some(detail) = self.detail.as_mut() {
                detail.action_error = action.title;
            }
            cx.notify();
            return;
        }
        if action.kind == ActionKind::ViewCi {
            self.set_tab(Tab::Ci, cx);
            return;
        }
        let noun = actions::change_noun(ws.pr_provider.as_deref());
        match Command::for_action(action.kind, &ws, noun) {
            Some(command) => self.run_command("primary", command, cx),
            None => {
                if let Some(detail) = self.detail.as_mut() {
                    detail.action_error = Some(match action.kind {
                        ActionKind::Approve => "The approval is no longer available.".to_owned(),
                        _ => "There is no run for this action.".to_owned(),
                    });
                }
                cx.notify();
            }
        }
    }

    pub(super) fn primary_action(&self, ws: &Workstream) -> Option<actions::PrimaryAction> {
        let detail = self.detail.as_ref().filter(|d| d.workstream_id == ws.id);
        let context = ActionContext::new(
            ws,
            self.app.project(&ws.project_id),
            &self.app.providers,
            detail.and_then(|d| d.change.as_ref()),
            detail.and_then(|d| d.change_error.as_deref()),
        );
        self.branch_state(ws).action(actions::primary_action(&context))
    }

    /// Where the branch stands, as the control plane presents it: the same state the sidebar row shows.
    pub(super) fn branch_state(&self, ws: &Workstream) -> BranchState {
        branch_state(ws)
    }

    pub(super) fn load_diff(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if detail.diff_loading {
            return;
        }
        detail.diff_loading = true;
        detail.diff_stale = false;
        // A refresh keeps the last diff on screen; only the first read shows
        // the loading note.
        if !matches!(detail.diff, DiffState::Loaded { .. }) {
            detail.diff = DiffState::Loading;
        }
        let id = detail.workstream_id.clone();
        let request_id = id.clone();
        self.fetch(
            cx,
            move |client| {
                // Parsing a large patch is not UI work: it runs beside the
                // request, so a big diff never freezes the window.
                client
                    .workstream_diff(&request_id)
                    .map(|diff| (parse_patch(&diff.patch), diff))
            },
            move |this, result, cx| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.diff_loading = false;
                detail.diff = match result {
                    Ok((parsed, diff)) => {
                        let entries = diff_file_entries(&diff.numstat, &parsed);
                        detail.diff_file = keep_diff_file(detail.diff_file.as_deref(), &entries);
                        DiffState::Loaded {
                            diff: Rc::new(diff),
                            parsed: Rc::new(parsed),
                        }
                    }
                    Err(error) => DiffState::Failed(error.to_string()),
                };
                let again = detail.diff_stale;
                if again {
                    this.load_diff(cx);
                }
            },
        );
    }

    /// Show one file of the loaded diff, at its first row.
    pub(super) fn set_diff_file(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(detail) = self.detail.as_mut() {
            detail.diff_file = Some(path);
            self.diff_scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    /// The selected work came back from a run ready for review: read its
    /// steps again, since the run may have changed them. Nothing runs.
    pub(super) fn refresh_steps(&mut self, before: Option<String>, cx: &mut Context<Self>) {
        let Some(ws) = self.selected_workstream() else { return };
        if verify::steps_arrived(before.as_deref(), &ws.status) {
            let id = ws.id.clone();
            self.inspector.update(cx, |inspector, cx| inspector.show(&id, true, cx));
        }
    }

    pub(super) fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.others.close();
        self.tab = tab;
        self.host.changed();
        if tab == Tab::Changes {
            let needs = self.detail.as_ref().is_some_and(|d| {
                matches!(d.diff, DiffState::Idle | DiffState::Failed(_)) || d.diff_stale
            });
            if needs {
                self.load_diff(cx);
            }
        }
        if tab == Tab::Task {
            self.load_task(cx);
        }
        if tab == Tab::Ci {
            self.ci.update(cx, |ci, cx| ci.refresh(cx));
        }
        if tab == Tab::Stages {
            self.stages.update(cx, |stages, cx| stages.refresh(cx));
        }
        if tab == Tab::Memory {
            let needs = self
                .detail
                .as_ref()
                .is_some_and(|d| d.memory.is_none() && !d.memory_loading);
            if needs {
                self.load_memory_context(cx);
            }
        }
        cx.notify();
    }

    /* ---------------------------------------------------------------- */
    /* Rendering                                                         */
    /* ---------------------------------------------------------------- */

    pub(super) fn render_detail_head(
        &self,
        ws: &Workstream,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let base = theme().base;
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(20.))
            .pt(px(12.))
            .border_b_1()
            .border_color(color(base.line))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(240.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            // The title shrinks and wraps rather than running
                            // underneath the actions beside it.
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(ws.title.clone()),
                            )
                            .children(kind_badge(ws).map(|badge| Pill::new("kind", badge)))
                            .when(ws.archived, |el| el.child(Pill::new("archived", "Archived"))),
                    )
                    .child(self.render_head_actions(ws, cx)),
            )
            .children(crate::marks::chain_line(ws, |id| self.listed(id), {
                let this = cx.entity().downgrade();
                move |id, _, cx| {
                    let _ = this.update(cx, |this, cx| this.open_listed(id, cx));
                }
            }))
            .child(render_usage_line(self.detail.as_ref()))
            .children(self.render_action_status())
            .children(self.render_stopped_banner(ws, cx))
            .child(self.render_view_strip(cx))
    }

    /// The detail's tabs, as the layout orders them, then other plugins' tabs.
    fn render_view_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs();
        let selected = match self.others.selected() {
            Some(ix) => tabs.len() + ix,
            None => tabs
                .iter()
                .position(|tab| *tab == self.current_tab())
                .unwrap_or(0),
        };
        Tabs::new("detail-tabs")
            .items(
                tabs.iter()
                    .map(|tab| tab.label().to_owned())
                    .chain(self.others.titles()),
            )
            .selected(selected)
            .on_select(cx.listener(move |this, ix: &usize, window, cx| {
                match tabs.get(*ix) {
                    Some(tab) => this.set_tab(*tab, cx),
                    None => {
                        this.others.open(*ix - tabs.len(), window, cx);
                        cx.notify();
                    }
                }
            }))
    }

    /// One calm trailing group: the next step first, coloured by where the
    /// branch stands (green ready to merge, amber conflicts, red CI failing)
    /// with that state on hover, the secondary actions plain, and a
    /// destructive one last in the danger style. The header says the state
    /// nowhere else.
    pub(super) fn render_head_actions(
        &self,
        ws: &Workstream,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.detail.as_ref().and_then(|d| d.busy.clone());
        let idle = busy.is_none();
        let action = self.primary_action(ws);
        let destructive = action.as_ref().is_some_and(|a| a.kind == ActionKind::Cancel);
        let state = self.branch_state(ws);
        let primary = action.map(|action| {
            let pending = busy.as_deref() == Some("primary");
            let variant = match state.button_tone(action.kind) {
                ButtonTone::Plain => ButtonVariant::Plain,
                ButtonTone::Primary => ButtonVariant::Primary,
                ButtonTone::Success => ButtonVariant::Success,
                ButtonTone::Warning => ButtonVariant::Warning,
                ButtonTone::Danger => ButtonVariant::Danger,
            };
            Button::new("primary-action", action.label.clone())
                .variant(variant)
                .when_some(action.title.clone(), |button, title| button.tooltip_text(title))
                .pending(pending)
                .disabled(!idle || action.disabled)
                // Clicking a disabled action explains why, like the web's banner.
                .explains_when_disabled()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx)))
                .into_any_element()
        });
        let archived = ws.archived;
        let archive_label = if archived { "Restore" } else { "Archive" };
        let id = ws.id.clone();
        let archive = Button::new("archive", archive_label)
            .pending(busy.as_deref() == Some("archive"))
            .disabled(!idle)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.run_command("archive", Command::archive(&id, !archived), cx)
            }));
        let (lead, last) = if destructive { (None, primary) } else { (primary, None) };
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(6.))
            .children(lead)
            .child(archive)
            .children(self.render_fork_button(ws, cx))
            .children(last)
    }

    /// Pending, refused and confirmed writes, under the header.
    pub(super) fn render_action_status(&self) -> Option<AnyElement> {
        let detail = self.detail.as_ref()?;
        if let Some(error) = &detail.action_error {
            return Some(Banner::error(error.clone()).into_any_element());
        }
        let text = match (&detail.busy, &detail.action_note) {
            (Some(_), _) => "Sending to the control plane…".to_owned(),
            (None, Some(note)) => note.clone(),
            (None, None) => return None,
        };
        Some(
            div()
                .text_size(px(12.))
                .text_color(color(theme().base.dim))
                .child(text)
                .into_any_element(),
        )
    }

    /// A diff that could not be read: the reason, and a way to ask again.
    fn render_diff_failure(&self, message: String, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .p(px(20.))
            .child(
                Banner::error(message).action(
                    Button::new("diff-retry", "Retry")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load_diff(cx))),
                ),
            )
            .into_any_element()
    }

    /// The diff could not be read for a reason that is not "no changes".
    fn render_diff_unavailable(&self, reason: String, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .p(px(20.))
            .child(
                Banner::warning(reason).action(
                    Button::new("diff-retry", "Retry")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load_diff(cx))),
                ),
            )
            .into_any_element()
    }

    pub(super) fn render_changes(&self, detail: &Detail, cx: &mut Context<Self>) -> AnyElement {
        let (diff, parsed) = match &detail.diff {
            DiffState::Idle | DiffState::Loading => {
                return EmptyNote::new("Loading changes…".to_owned()).into_any_element()
            }
            DiffState::Failed(error) => {
                return self.render_diff_failure(
                    format!("Could not load the changes: {error}"),
                    cx,
                )
            }
            DiffState::Loaded { diff, parsed } => (diff.clone(), parsed.clone()),
        };
        if let Some(error) = diff.error.clone() {
            return self.render_diff_failure(format!("Could not load the changes: {error}"), cx);
        }
        let unavailable = diff.unavailable();
        if unavailable {
            return self.render_diff_unavailable(
                diff.note
                    .clone()
                    .unwrap_or_else(|| "The changes are unavailable.".to_owned()),
                cx,
            );
        }

        let files = Rc::new(diff_file_entries(&diff.numstat, &parsed));
        if files.is_empty() {
            let note = diff
                .note
                .clone()
                .unwrap_or_else(|| "No changes on this branch.".to_owned());
            return EmptyNote::new(note).into_any_element();
        }

        let selected = detail
            .diff_file
            .clone()
            .filter(|path| files.iter().any(|file| &file.path == path))
            .or_else(|| files.first().map(|file| file.path.clone()));
        let selected_ix = selected
            .as_ref()
            .and_then(|path| files.iter().position(|file| &file.path == path));
        let selected_has_patch = selected_ix.is_some_and(|ix| files[ix].has_patch);

        let summary = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(8.))
            .border_b_1()
            .border_color(color(theme().base.line_soft))
            .text_size(px(12.))
            .text_color(color(theme().base.dim))
            .child(format!("{} files", diff.files.max(files.len() as i64)))
            .child(
                div()
                    .text_color(color(theme().base.green))
                    .child(format!("+{}", diff.additions)),
            )
            .child(
                div()
                    .text_color(color(theme().base.red))
                    .child(format!("−{}", diff.deletions)),
            )
            .when_some(
                diff.base.clone().zip(diff.head.clone()),
                |el, (base, head)| el.child(mono(format!("{base} … {head}"))),
            )
            .when(!diff.commits.is_empty(), |el| {
                el.child(format!("{} commits", diff.commits.len()))
            })
            .when_some(diff.partial_note().map(str::to_owned), |el, note| {
                el.child(div().text_color(color(theme().base.amber)).child(note))
            })
            .when_some(
                diff.note.clone().filter(|_| !diff.truncated),
                |el, note| el.child(div().text_color(color(theme().base.amber)).child(note)),
            )
            .when(detail.diff_loading, |el| {
                el.child(
                    div()
                        .text_color(color(theme().base.amber))
                        .child("updating…"),
                )
            });

        let rows = files.clone();
        let click_rows = files.clone();
        let file_list = SelectableList::new("diff-files", files.len(), move |ix, _window, _cx| {
            let file = &rows[ix];
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .pr(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_ellipsis()
                        .text_size(px(12.))
                        .child(file.path.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(color(theme().base.green))
                        .child(format!("+{}", file.additions)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(color(theme().base.red))
                        .child(format!("−{}", file.deletions)),
                )
                .into_any_element()
        })
        .selected(selected_ix)
        .row_height(px(30.))
        .track_scroll(self.diff_files_scroll.clone())
        .track_focus(&self.diff_files_focus)
        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
            if let Some(file) = click_rows.get(*ix) {
                this.set_diff_file(file.path.clone(), cx);
            }
        }));

        let diff_pane = match selected.as_deref().and_then(|path| parsed.file_lines(path)) {
            Some(range) if selected_has_patch => {
                let lines = parsed.clone();
                let start = range.start;
                uniform_list(
                    ("diff", selected_ix.unwrap_or(0)),
                    range.len(),
                    move |rows: Range<usize>, _window, _cx| {
                        rows.map(|ix| diff_row(&lines, start + ix)).collect::<Vec<_>>()
                    },
                )
                .track_scroll(self.diff_scroll.clone())
                .flex_1()
                .into_any_element()
            }
            _ => EmptyNote::new(
                "No textual diff in this file (binary, or the forge left it out).".to_owned(),
            )
            .compact()
            .into_any_element(),
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(summary)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(autopilot_ui::Resizable::new(
                        panels::ENGINEERING_FILES,
                        Edge::Right,
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(color(theme().base.line_soft))
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(12.))
                                    .py(px(8.))
                                    .text_size(px(11.))
                                    .text_color(color(theme().base.faint))
                                    .child(format!("{} FILES", files.len())),
                            )
                            .child(file_list),
                    ))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(diff_pane)),
            )
            .into_any_element()
    }

    /// Read the ticket the latest run started from. Reopening the tab reads
    /// again, so a run that has since started shows its capture.
    pub(super) fn load_task(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if matches!(detail.task, TaskState::Loading) {
            return;
        }
        if !matches!(detail.task, TaskState::Loaded(_)) {
            detail.task = TaskState::Loading;
        }
        let id = detail.workstream_id.clone();
        let request_id = id.clone();
        self.fetch(
            cx,
            move |client| client.workstream_task_snapshot(&request_id),
            move |this, result, _| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.task = match result {
                    Ok(snapshot) => TaskState::Loaded(Box::new(snapshot)),
                    Err(error) => TaskState::Failed(error.to_string()),
                };
            },
        );
    }

    /// A ticket the Stages tab names (a split's resulting ticket), on its page.
    pub(super) fn open_stage_ticket(&self, id: &str) {
        let Some(ws) = self.selected_workstream() else { return };
        self.open_ticket(id, false, &ws.project_id);
    }

    /// Show the owning surface for a ticket; the Run tab never edits one.
    fn open_ticket(&self, id: &str, design: bool, project_id: &str) {
        let name = if design {
            intents::DESIGN_TASK_OPEN
        } else {
            intents::TASK_OPEN
        };
        self.host
            .intent(Intent::new(name).with("id", id).in_project(project_id));
    }

    /// The ticket as the latest run started from it: read-only, in the
    /// description, relations and attachments the run was given.
    pub(super) fn render_task(
        &self,
        detail: &Detail,
        ws: &Workstream,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let mut body = screen::tab_body("workstream-task");
        let snapshot = match &detail.task {
            TaskState::Idle | TaskState::Loading => {
                return body
                    .child(EmptyNote::new("Loading what this run was given…"))
                    .into_any_element()
            }
            TaskState::Failed(error) => {
                return body
                    .child(Banner::error(format!(
                        "Could not load what this run was given: {error}"
                    )))
                    .into_any_element()
            }
            TaskState::Loaded(snapshot) => snapshot.as_ref(),
        };
        let project_id = ws.project_id.clone();
        let context = snapshot.context_shown();
        let ticket = snapshot.shown();

        let run = snapshot
            .run_id
            .clone()
            .map(|id| format!("Run {id}"))
            .unwrap_or_else(|| "Run".to_owned());
        let run_line = match (&snapshot.run_status, context.as_ref().ok()) {
            (Some(status), Some(context)) => format!(
                "{run} · {status} · captured {}",
                context.captured_at.chars().take(16).collect::<String>()
            ),
            (Some(status), None) => format!("{run} · {status}"),
            (None, Some(context)) => format!(
                "{run} · captured {}",
                context.captured_at.chars().take(16).collect::<String>()
            ),
            (None, None) => run,
        };
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Run context"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(color(base.faint))
                        .child(run_line),
                )
                .child(hint(
                    "What this run was given and what it could reach, recorded when it started. Read-only: the ticket, design, tools, credentials and access keep their own surfaces.",
                )),
        );

        body = match context {
            Ok(context) => {
                let mut body = body;
                body = body.children(self.render_context_prompt(context));
                body = body.children(self.render_context_instructions(context, &project_id, cx));
                body = body.child(self.render_ticket(snapshot, false, ticket, &project_id, cx));
                body = body.child(self.render_context_design(context, ticket, &project_id, cx));
                body = body.child(self.render_context_attachments(context, cx));
                body = body.children(self.render_context_harness(context));
                body = body.children(self.render_context_tools(context, &project_id, cx));
                body = body.children(self.render_context_credentials(context, cx));
                body = body.children(self.render_context_repository(context, &project_id, cx));
                body = body.child(self.render_context_withheld(context));
                body
            }
            Err(ContextAbsent::DesignMissing) => body
                .child(section_head(
                    "Pinned design",
                    Some("The design this run needed was not supplied"),
                ))
                .child(Banner::error(
                    snapshot.design_missing.clone().unwrap_or_default(),
                ))
                .child(Banner::neutral(ContextAbsent::DesignMissing.message()))
                .child(self.render_ticket(snapshot, true, ticket, &project_id, cx)),
            Err(absent) => {
                let banner = match absent {
                    ContextAbsent::Missing => Banner::warning(absent.message()),
                    _ => Banner::neutral(absent.message()),
                };
                // Billing is decided when the run is created, before its
                // context is captured: every run states how it pays.
                let billing = (absent != ContextAbsent::NoRun)
                    .then_some(ws.latest_run.as_ref())
                    .flatten()
                    .map(|run| {
                        billing_fact(
                            run.billing
                                .as_ref()
                                .map(|b| (b.label.as_str(), b.mode.as_str(), b.source.as_str())),
                        )
                    });
                body.child(banner)
                    .children(billing)
                    .child(self.render_ticket(snapshot, true, ticket, &project_id, cx))
            }
        };

        body.into_any_element()
    }

    /// The resolved task prompt and the parts the lease granted.
    fn render_context_prompt(&self, context: &RunContextSnapshot) -> Vec<AnyElement> {
        let base = theme().base;
        let mut out = vec![section_head(
            "Resolved prompt",
            Some("The task objective the control plane handed the worker"),
        )
        .into_any_element()];
        out.push(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(mono(format!("Risk · {}", context.prompt.risk)))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(color(base.faint))
                        .child(format!("{} prompt parts", context.prompt.parts.len())),
                )
                .into_any_element(),
        );
        if context.prompt.objective.trim().is_empty() {
            out.push(EmptyNote::new("This run had no prompt objective.").into_any_element());
        } else {
            out.push(code_well(
                "run-context-prompt",
                context.prompt.objective.clone(),
                320.,
            ));
            out.push(
                div()
                    .text_size(px(11.))
                    .text_color(color(theme().base.faint))
                    .child(format!(
                        "{} characters · scroll the prompt well for the full text",
                        context.prompt.objective.chars().count()
                    ))
                    .into_any_element(),
            );
        }
        if !context.prompt.parts.is_empty() {
            out.push(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(context.prompt.parts.iter().map(|part| Tag::new(part.clone())))
                    .into_any_element(),
            );
        }
        if !context.prompt.plugin_instructions.is_empty() {
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(section_head("Agent instructions", None))
                    .children(context.prompt.plugin_instructions.iter().map(|instruction| {
                        div()
                            .text_size(px(12.))
                            .text_color(color(base.dim))
                            .child(instruction.clone())
                    }))
                    .into_any_element(),
            );
        }
        if !context.prompt.plugin_tools.is_empty() {
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(section_head("Plugin tools", None))
                    .children(context.prompt.plugin_tools.iter().map(|tool| {
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(mono(tool.id.clone()))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(color(base.dim))
                                    .child(tool.usage.clone()),
                            )
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    fn render_context_instructions(
        &self,
        context: &RunContextSnapshot,
        project_id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let base = theme().base;
        let mut out = vec![section_head(
            "Project instructions",
            Some("The project playbook this run received"),
        )
        .into_any_element()];
        if context.project_instructions.entries.is_empty() {
            out.push(
                EmptyNote::new("No project instructions were recorded for this project.")
                    .into_any_element(),
            );
        } else {
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(context.project_instructions.entries.iter().map(|entry| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .px(px(12.))
                            .py(px(9.))
                            .rounded(theme().radius())
                            .bg(color(base.panel))
                            .border_1()
                            .border_color(color(base.line))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(entry.label.clone()),
                            )
                            .child(code_block(entry.value.clone()))
                            .children(entry.note.clone().map(|note| {
                                div()
                                    .text_size(px(11.5))
                                    .text_color(color(base.amber))
                                    .child(format!("Note: {note}"))
                            }))
                            .children(entry.recorded_by.clone().map(|run| {
                                div()
                                    .text_size(px(11.))
                                    .text_color(color(base.faint))
                                    .child(format!("Recorded by run {run}."))
                            }))
                    }))
                    .into_any_element(),
            );
        }
        if context.project_instructions.record_offered {
            out.push(
                div()
                    .text_size(px(12.))
                    .text_color(color(base.dim))
                    .child(if context.project_instructions.missing.is_empty() {
                        "This run could correct a playbook entry that no longer works.".to_owned()
                    } else {
                        format!(
                            "This run was told to record: {}.",
                            context.project_instructions.missing.join(", ")
                        )
                    })
                    .into_any_element(),
            );
        }
        let project = project_id.to_owned();
        out.push(
            Button::new("run-project-instructions", "Edit in project settings").on_click(
                cx.listener(move |this, _: &ClickEvent, _, _| {
                    this.host.intent(
                        Intent::new(intents::PROJECT_SETTINGS_OPEN)
                            .with("id", project.clone())
                            .in_project(project.clone()),
                    );
                }),
            )
            .into_any_element(),
        );
        out
    }

    fn render_ticket(
        &self,
        snapshot: &WorkstreamTaskSnapshot,
        show_attachments: bool,
        ticket: Result<&TaskSnapshot, autopilot_shared::task_snapshot::Absent>,
        project_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let mut out = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(section_head("Ticket snapshot", Some("The ticket content this run received")));
        let ticket = match ticket {
            Ok(ticket) => ticket,
            Err(absent) => {
                return out.child(EmptyNote::new(absent.message())).into_any_element();
            }
        };
        if let Some(message) = snapshot.outdated_notice() {
            let banner = Banner::warning(message);
            out = out.child(match &snapshot.current {
                Some(current) => {
                    let (id, design, project) = (
                        current.id.clone(),
                        ticket.is_design(),
                        project_id.to_owned(),
                    );
                    banner.action(
                        Button::new("task-open-current", "Open current ticket").on_click(
                            cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.open_ticket(&id, design, &project)
                            }),
                        ),
                    )
                }
                None => banner,
            });
        }
        out = out
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ticket.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(color(base.faint))
                            .child(format!(
                                "As the run started · {}",
                                ticket.captured_at.chars().take(16).collect::<String>()
                            )),
                    ),
            )
            .child(section_head("Description", None));
        let description = ticket.visible_description();
        out = if description.is_empty() {
            out.child(EmptyNote::new("This ticket had no description."))
        } else {
            out.child(div().flex().flex_col().gap(px(6.)).children(markdown::render(
                &description,
                "task-description",
                &self.links,
            )))
        };
        let relations = ticket.relations();
        if !relations.is_empty() {
            out = out.child(section_head("Relations", None)).children(
                relations
                    .into_iter()
                    .enumerate()
                    .map(|(ix, relation)| {
                        let value = match relation.target {
                            Some(target) => {
                                let project = project_id.to_owned();
                                Button::new(
                                    SharedString::from(format!("task-relation-{ix}")),
                                    relation.value,
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| match &target {
                                        Target::Url(url) if url.starts_with("http") => cx.open_url(url),
                                        Target::Url(_) => {}
                                        Target::Task { id, design } => {
                                            this.open_ticket(id, *design, &project)
                                        }
                                    },
                                ))
                                .into_any_element()
                            }
                            None => div().child(relation.value).into_any_element(),
                        };
                        fact(relation.label, value)
                    }),
            );
        }
        if show_attachments {
            let images = ticket.images();
            if !images.is_empty() {
                let mut thumbs = Vec::with_capacity(images.len());
                for (ix, image) in images.iter().enumerate() {
                    let picture = images::attachment(&image.id, cx);
                    let (all, weak) = (images.clone(), cx.entity().downgrade());
                    thumbs.push(
                        thumbnail(
                            SharedString::from(format!("task-image-{ix}")),
                            &picture,
                            200.,
                            140.,
                            move |_: &ClickEvent, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.open_viewer(all.clone(), ix, cx)
                                });
                            },
                        )
                        .into_any_element(),
                    );
                }
                out = out
                    .child(section_head("Attachments", None))
                    .child(div().flex().flex_wrap().gap(px(8.)).children(thumbs));
            }
        }
        out.into_any_element()
    }

    fn render_context_design(
        &self,
        context: &RunContextSnapshot,
        ticket: Result<&TaskSnapshot, autopilot_shared::task_snapshot::Absent>,
        project_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut out = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(section_head("Pinned design", Some("The approved artifact this run received")));
        let Some(design) = &context.design else {
            return out
                .child(EmptyNote::new("No approved design was pinned to this ticket."))
                .into_any_element();
        };
        let link = ticket.ok().and_then(|ticket| {
            ticket
                .design_ticket
                .as_ref()
                .map(|link| link.id.clone())
                .or_else(|| ticket.is_design().then(|| ticket.task_id.clone()))
        });
        // The title is often a sentence: it wraps on its own line so the
        // version stays readable at the 900px minimum width.
        out = out
            .child(
                div()
                    .w_full()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(design.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(Tag::new(format!("v{}", design.version)))
                    .child(Tag::new(design.format.clone()))
                    .child(Tag::new(design.mode.clone())),
            )
            .child(fact("Artifact", mono(design.path.clone())))
            .children(design.relative_path.clone().map(|relative| {
                fact("In the worktree", mono(relative))
            }));
        if let Some(link_id) = link {
            let project = project_id.to_owned();
            out = out.child(
                Button::new("run-open-design", "Open design")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                        this.open_ticket(&link_id, true, &project)
                    })),
            );
        }
        out = match &design.body {
            None => out.child(Banner::warning(format!(
                "The pinned artifact body could not be read when this snapshot was taken. The run received {}.",
                design.path
            ))),
            Some(body) if design.format == "markdown" => out.child(
                div()
                    .id("run-context-design")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(markdown::render(body, "run-design-body", &self.links)),
            ),
            Some(body) => out.child(code_well("run-context-design", body.clone(), 360.)),
        };
        if let Some(asset) = &design.asset {
            out = out
                .child(section_head("Chosen visual", None))
                .child(fact("Asset", mono(asset.path.clone())));
            out = match &asset.body {
                Some(body) => out.child(code_well("run-context-design-asset", body.clone(), 220.)),
                None => out.child(Banner::warning(format!(
                    "The chosen visual could not be read when this snapshot was taken. The run received {}.",
                    asset.path
                ))),
            };
        }
        out.into_any_element()
    }

    fn render_context_attachments(
        &self,
        context: &RunContextSnapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let mut out = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(section_head(
                "Attachments",
                Some("The images and files this run received"),
            ));
        if context.attachments.is_empty() {
            return out
                .child(EmptyNote::new("No attachments were given to this run."))
                .into_any_element();
        }
        let images = context.images();
        if !images.is_empty() {
            let mut thumbs = Vec::with_capacity(images.len());
            for (ix, image) in images.iter().enumerate() {
                let picture = images::attachment(&image.id, cx);
                let (all, weak) = (images.clone(), cx.entity().downgrade());
                thumbs.push(
                    thumbnail(
                        SharedString::from(format!("task-image-{ix}")),
                        &picture,
                        200.,
                        140.,
                        move |_: &ClickEvent, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.open_viewer(all.clone(), ix, cx));
                        },
                    )
                    .into_any_element(),
                );
            }
            out = out.child(div().flex().flex_wrap().gap(px(8.)).children(thumbs));
        }
        out = out.children(context.attachments.iter().map(|attachment| {
            if !attachment.is_readable() {
                div()
                    .text_size(px(12.))
                    .text_color(color(base.amber))
                    .child(format!(
                        "{} · not readable · {}",
                        attachment.name,
                        attachment
                            .reason
                            .clone()
                            .unwrap_or_else(|| "the stored bytes could not be read".to_owned())
                    ))
                    .into_any_element()
            } else if attachment.mime_type.starts_with("image/") {
                div().into_any_element()
            } else {
                non_image_row(attachment)
            }
        }));
        out.into_any_element()
    }

    fn render_context_harness(&self, context: &RunContextSnapshot) -> Vec<AnyElement> {
        let harness = &context.harness;
        vec![
            section_head("Harness and model", None).into_any_element(),
            fact(
                "Harness",
                div()
                    .child(format!(
                        "{} · {}",
                        harness.adapter,
                        harness.model.clone().unwrap_or_else(|| "harness default".to_owned())
                    ))
                    .into_any_element(),
            ),
            fact(
                "Profile",
                div()
                    .child(
                        harness
                            .profile_name
                            .clone()
                            .or_else(|| harness.profile_id.clone())
                            .unwrap_or_else(|| "Ambient sign-in".to_owned()),
                    )
                    .into_any_element(),
            ),
            fact(
                "Computer",
                div()
                    .child(
                        harness
                            .runtime_name
                            .clone()
                            .or_else(|| harness.runtime_id.clone())
                            .unwrap_or_else(|| "not recorded".to_owned()),
                    )
                    .into_any_element(),
            ),
            fact(
                "Session",
                div()
                    .child(if harness.resume_session {
                        "Resumed from the previous run"
                    } else {
                        "Started a new session"
                    })
                    .into_any_element(),
            ),
            fact(
                "Merge-conflict run",
                div()
                    .child(if harness.conflict_fix { "Yes" } else { "No" })
                    .into_any_element(),
            ),
        ]
    }

    fn render_context_tools(
        &self,
        context: &RunContextSnapshot,
        project_id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let base = theme().base;
        let mut out = vec![section_head(
            "Tool grants",
            Some(&format!(
                "{} granted · {} withheld",
                context.tools.granted.len(),
                context.tools.withheld.len()
            )),
        )
        .into_any_element()];
        if context.tools.granted.is_empty() {
            out.push(EmptyNote::new("No tools were advertised to this run.").into_any_element());
        } else {
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .children(context.tools.granted.iter().map(|tool| {
                        let mut row = fact(
                            tool.name.clone(),
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .child(mono(tool.id.clone()))
                                .child(Tag::new(tool.permission.clone()))
                                .child(Tag::new(format!("v{}", tool.version)))
                                .child(Tag::new(tool.scope.clone()))
                                .into_any_element(),
                        );
                        if let Some(usage) = &tool.usage {
                            row = div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(row)
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(color(base.faint))
                                        .child(usage.clone()),
                                )
                                .into_any_element();
                        }
                        row
                    }))
                    .into_any_element(),
            );
        }
        if !context.tools.withheld.is_empty() {
            out.push(section_head("Not granted", None).into_any_element());
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .children(context.tools.withheld.iter().map(|tool| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(color(base.text))
                                            .child(tool.name.clone()),
                                    )
                                    .child(mono(tool.id.clone())),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(color(base.amber))
                                    .child(tool.reason.clone()),
                            )
                    }))
                    .into_any_element(),
            );
        }
        out.extend(self.render_context_approvals(context));
        let project = project_id.to_owned();
        out.push(
            Button::new("run-project-tools", "Manage tools in project settings").on_click(
                cx.listener(move |this, _: &ClickEvent, _, _| {
                    this.host.intent(
                        Intent::new(intents::PROJECT_SETTINGS_OPEN)
                            .with("id", project.clone())
                            .in_project(project.clone()),
                    );
                }),
            )
            .into_any_element(),
        );
        out
    }

    /// The commands and tools the run could use without a per-call approval.
    fn render_context_approvals(&self, context: &RunContextSnapshot) -> Vec<AnyElement> {
        let Some(approvals) = context.tools.approvals.as_ref() else {
            return vec![
                section_head("Allowed without asking", None).into_any_element(),
                EmptyNote::new("Not recorded for this run; it started before the approval policy was captured.")
                    .into_any_element(),
            ];
        };
        let summary = approvals.summary();
        let mut out = vec![
            section_head("Allowed without asking", Some(&summary.meta)).into_any_element(),
            hint(summary.hint).into_any_element(),
        ];
        if !summary.auto_approve && summary.listed.is_empty() {
            out.push(
                EmptyNote::new("Only the built-in checks, installs and read-only commands.").into_any_element(),
            );
        }
        if !summary.listed.is_empty() {
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .children(summary.listed.into_iter().map(|row| {
                        fact(
                            row.source,
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .child(mono(row.label))
                                .into_any_element(),
                        )
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    fn render_context_credentials(
        &self,
        context: &RunContextSnapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let base = theme().base;
        let credentials = &context.credentials;
        let mut out = vec![
            section_head("Credentials and access", None).into_any_element(),
            hint("Presence, scope and revocation only. No credential value is ever stored or shown.")
                .into_any_element(),
        ];
        out.push(billing_fact(
            credentials
                .billing
                .as_ref()
                .map(|b| (b.label.as_str(), b.mode.as_str(), b.source.as_str())),
        ));
        out.push(match &credentials.harness {
            Some(harness) if harness.present => fact(
                "Harness credential",
                div()
                    .child(format!(
                        "Present · {} · {}",
                        harness.kind.clone().unwrap_or_else(|| "unknown kind".to_owned()),
                        harness.env_var.clone().unwrap_or_else(|| "no environment variable".to_owned())
                    ))
                    .into_any_element(),
            ),
            Some(harness) => fact(
                "Harness credential",
                div()
                    .child(format!(
                        "None attached to profile {}",
                        harness.profile_id.clone().unwrap_or_default()
                    ))
                    .into_any_element(),
            ),
            None => fact(
                "Harness credential",
                div().child("No control-plane credential was needed.").into_any_element(),
            ),
        });
        out.push(match &credentials.broker {
            Some(broker) if broker.present => fact(
                "Broker",
                div()
                    .child(format!(
                        "Subscription capability present · account {}",
                        broker.account_id.clone().unwrap_or_else(|| "unknown".to_owned())
                    ))
                    .into_any_element(),
            ),
            _ => fact(
                "Broker",
                div().child("No broker capability was issued.").into_any_element(),
            ),
        });
        if credentials.access.is_empty() {
            out.push(
                EmptyNote::new("No environment access grant was retained for this project.")
                    .into_any_element(),
            );
        } else {
            out.push(section_head("External access", None).into_any_element());
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .children(credentials.access.iter().map(|grant| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(grant.environment.clone()),
                                    )
                                    .child(Tag::new(grant.state_label.clone())),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(color(base.dim))
                                    .child(format!(
                                        "{} · identity {} · scope {}",
                                        grant.kind, grant.identity, grant.scope
                                    )),
                            )
                            .children(grant.revoked_at.clone().map(|at| {
                                div()
                                    .text_size(px(11.))
                                    .text_color(color(base.amber))
                                    .child(format!("Revoked {}", at.chars().take(10).collect::<String>()))
                            }))
                            .children(grant.last_used_at.clone().map(|at| {
                                div()
                                    .text_size(px(11.))
                                    .text_color(color(base.faint))
                                    .child(format!("Last used {}", at.chars().take(16).collect::<String>()))
                            }))
                    }))
                    .into_any_element(),
            );
        }
        out.push(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    Button::new("run-external-access", "Open external access").on_click(
                        cx.listener(|this, _: &ClickEvent, _, _| {
                            this.host.intent(
                                Intent::new(intents::SETTINGS_SECTION_OPEN)
                                    .with("section", "external-access"),
                            );
                        }),
                    ),
                )
                .child(
                    Button::new("run-open-accounts", "Open accounts").on_click(
                        cx.listener(|this, _: &ClickEvent, _, _| {
                            this.host.intent(
                                Intent::new(intents::SETTINGS_SECTION_OPEN).with("section", "accounts"),
                            );
                        }),
                    ),
                )
                .into_any_element(),
        );
        out
    }

    fn render_context_repository(
        &self,
        context: &RunContextSnapshot,
        project_id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let base = theme().base;
        let repository = &context.repository;
        let mut out = vec![section_head(
            "Repository and forge",
            Some("What this run could read, write and open"),
        )
        .into_any_element()];
        if repository.id.is_none() {
            out.push(
                EmptyNote::new("No repository was linked to this workstream; the run had no repository or forge access.")
                    .into_any_element(),
            );
        } else {
            out.push(fact(
                "Repository",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(format!(
                        "{} · {}",
                        repository.name.clone().unwrap_or_else(|| "unnamed".to_owned()),
                        repository.provider_label.clone().unwrap_or_else(|| "local".to_owned())
                    ))
                    .children(repository.remote.clone().map(mono))
                    .into_any_element(),
            ));
            out.push(fact(
                "Branch",
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(mono(repository.branch.clone()))
                    .child(mono(format!("from {}", repository.base_branch)))
                    .into_any_element(),
            ));
            out.push(fact(
                "Base commit",
                div()
                    .child(
                        repository
                            .base_sha
                            .clone()
                            .unwrap_or_else(|| "not recorded".to_owned()),
                    )
                    .into_any_element(),
            ));
            out.push(fact(
                "Workspace",
                div().child(repository.mode.clone()).into_any_element(),
            ));
            out.push(fact(
                "Push",
                div()
                    .child(match (
                        repository.mode.as_str(),
                        repository.push_branch.as_deref(),
                        repository.push,
                    ) {
                        ("shared", Some(branch), _) => format!(
                            "Shared worktree; the platform commits and pushes {branch}"
                        ),
                        (_, Some(branch), true) => format!("Can push {branch}"),
                        _ => "No push access".to_owned(),
                    })
                    .into_any_element(),
            ));
            out.push(fact(
                "Change request",
                div()
                    .child(if repository.open_change_request {
                        "The run could open one"
                    } else {
                        "Not granted to this run"
                    })
                    .into_any_element(),
            ));
            out.push(fact(
                "Forge credential",
                div()
                    .text_color(color(if repository.forge_credential {
                        base.dim
                    } else {
                        base.amber
                    }))
                    .child(if repository.forge_credential {
                        "Present"
                    } else {
                        "None available"
                    })
                    .into_any_element(),
            ));
        }
        let project = project_id.to_owned();
        out.push(
            Button::new("run-project-settings", "Open project settings").on_click(cx.listener(
                move |this, _: &ClickEvent, _, _| {
                    this.host.intent(
                        Intent::new(intents::PROJECT_SETTINGS_OPEN)
                            .with("id", project.clone())
                            .in_project(project.clone()),
                    );
                },
            ))
            .into_any_element(),
        );
        out
    }

    fn render_context_withheld(&self, context: &RunContextSnapshot) -> AnyElement {
        let base = theme().base;
        let withheld = context.withheld();
        let mut out = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(section_head(
                "What was withheld",
                Some("Every absence and its reason; nothing is silently omitted"),
            ));
        if withheld.is_empty() {
            return out
                .child(EmptyNote::new("Nothing was withheld for this run."))
                .into_any_element();
        }
        out = out.children(withheld.iter().map(|row| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(color(base.text))
                        .child(row.item.clone()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(color(base.amber))
                        .child(row.reason.clone()),
                )
        }));
        out.into_any_element()
    }

    pub(super) fn open_viewer(
        &mut self,
        images: Vec<AttachmentRef>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if index < images.len() {
            self.viewer = Some((images, index));
            self.focus_viewer = true;
            cx.notify();
        }
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.viewer = None;
        let back = self.return_focus.take().unwrap_or_else(|| self.focus.clone());
        window.focus(&back);
        cx.notify();
    }

    /// The image viewer, last in the view; focus moves into it on open and
    /// back where it was on close.
    pub(super) fn render_viewer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ImageViewer> {
        let (images, index) = self.viewer.clone()?;
        if std::mem::take(&mut self.focus_viewer) && !self.viewer_focus.is_focused(window) {
            self.return_focus = window.focused(cx);
            window.focus(&self.viewer_focus);
        }
        let weak = cx.entity().downgrade();
        let (close, show) = (weak.clone(), weak);
        Some(ImageViewer::new(
            images,
            index,
            self.viewer_focus.clone(),
            move |window, cx| {
                let _ = close.update(cx, |this, cx| this.close_viewer(window, cx));
            },
            move |index, _, cx| {
                let _ = show.update(cx, |this, cx| {
                    if let Some((_, shown)) = this.viewer.as_mut() {
                        *shown = index;
                        cx.notify();
                    }
                });
            },
        ))
    }

    /// Read every recorded run's usage for this workstream. The popover no
    /// longer carries the project breakdown, so this is where that data lives.
    pub(super) fn load_usage(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let Some(detail) = self.detail.as_mut().filter(|d| d.workstream_id == id) else {
            return;
        };
        if matches!(detail.usage, UsageState::Loading) {
            return;
        }
        detail.usage = UsageState::Loading;
        cx.notify();
        self.fetch(
            cx,
            |client| client.usage(None, None, "all"),
            move |this, result, _| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.usage = match result {
                    Ok(report) => UsageState::Loaded(workstream_usage(&report, &id)),
                    Err(error) => UsageState::Failed(error.to_string()),
                };
            },
        );
    }

    pub(super) fn load_memory_context(&mut self, cx: &mut Context<Self>) {
        let Some(workstream_id) = self.selected.clone() else {
            return;
        };
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if detail.memory_loading {
            return;
        }
        detail.memory_loading = true;
        detail.memory_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.workstream_memory_context(&workstream_id),
            move |this, result, _| {
                let Some(detail) = this.detail.as_mut() else {
                    return;
                };
                detail.memory_loading = false;
                match result {
                    Ok(context) => detail.memory = context,
                    Err(error) => detail.memory_error = Some(error.to_string()),
                }
            },
        );
    }

    /// The watches running on this workstream, for the watching bar.
    pub(super) fn load_watches(&mut self, cx: &mut Context<Self>) {
        let Some(workstream_id) = self.selected.clone() else {
            return;
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| client.active_watches(&workstream_id),
            move |this, result, _| {
                if let (Some(detail), Ok(watches)) = (this.detail.as_mut(), result) {
                    detail.watches = watches;
                }
            },
        );
    }

    fn stop_watch(&mut self, id: String, cx: &mut Context<Self>) {
        screen::fetch(
            &self.client,
            cx,
            move |client| client.stop_watch(&id),
            move |this, result, cx| {
                if let (Err(error), Some(detail)) = (result, this.detail.as_mut()) {
                    detail.action_error = Some(format!("Could not stop watching: {}", error.message()));
                }
                this.load_watches(cx);
            },
        );
    }

    /// "The agent is watching · <stream> · <computer>" with Stop, under the
    /// run's head while a watch runs (design annotation a2).
    fn render_watching(&self, detail: &Detail, cx: &mut Context<Self>) -> Option<AnyElement> {
        let watch = detail.watches.first()?.clone();
        let base = theme().base;
        let id = watch.id.clone();
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(9.))
                .px(px(20.))
                .py(px(8.))
                .bg(color(base.panel))
                .border_b_1()
                .border_color(color(base.line))
                .text_size(text::control())
                .child(div().text_color(color(base.green)).child("●"))
                .child(
                    div()
                        .flex()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(WATCHING))
                        .child(div().text_color(color(base.dim)).child(watch.bar_detail())),
                )
                .child(div().flex_1())
                .child(
                    Button::new(SharedString::from(format!("watch-stop-{id}")), "Stop")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.stop_watch(id.clone(), cx))),
                )
                .into_any_element(),
        )
    }

    /// The immutable starting-context note for this workstream's latest run.
    pub(super) fn render_memory(&self, detail: &Detail) -> AnyElement {
        let base = theme().base;
        let mut body = div()
            .id("workstream-memory")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(20.))
            .child(section_head(
                "Worker starting context",
                Some("Captured at run start; immutable"),
            ))
            .child(hint(
                "The exact project memories selected when this run started. Later corrections do not rewrite this note.",
            ));
        if detail.memory_loading {
            return body
                .child(EmptyNote::new("Loading starting context…"))
                .into_any_element();
        }
        if let Some(error) = &detail.memory_error {
            body = body.child(Banner::error(format!(
                "Could not load the starting context: {error}"
            )));
        }
        let Some(context) = &detail.memory else {
            return body
                .child(EmptyNote::new(if detail.memory_error.is_some() {
                    "No starting-context snapshot could be read.".to_owned()
                } else {
                    "No project memory was selected when this run started.".to_owned()
                }))
                .into_any_element();
        };
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(format!(
                    "Run {}",
                    context.run_id.chars().take(12).collect::<String>()
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(color(base.faint))
                        .child(context.created_at.chars().take(16).collect::<String>()),
                ),
        );
        if context.selection.items.is_empty() {
            body = body.child(EmptyNote::new(
                "No project memory was selected for this run.".to_owned(),
            ));
        } else {
            body = body.children(context.selection.items.iter().map(|memory| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(theme().radius())
                    .bg(color(base.panel))
                    .border_1()
                    .border_color(color(base.line))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(color(base.faint))
                            .child(memory.citation.clone()),
                    )
                    .child(
                        div()
                            .text_color(color(base.text))
                            .child(memory.statement.clone()),
                    )
            }));
        }
        body.into_any_element()
    }

    pub(super) fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let (Some(ws), Some(detail)) = (self.selected_workstream(), self.detail.as_ref()) else {
            return EmptyNote::new(if self.app.loaded {
                "Select a workstream.".to_owned()
            } else {
                "Connecting to the control plane…".to_owned()
            })
            .into_any_element();
        };
        let ws = ws.clone();
        let body = match (self.others.element(), self.current_tab()) {
            (Some(other), _) => other.into_any_element(),
            (None, Tab::Activity) => detail.chat.clone().into_any_element(),
            (None, Tab::Task) => self.render_task(detail, &ws, cx),
            (None, Tab::Changes) => self.render_changes(detail, cx),
            (None, Tab::Memory) => self.render_memory(detail),
            (None, Tab::Stages) => {
                self.stages.update(cx, |stages, cx| {
                    stages.show(&ws.id);
                    stages.visit(cx);
                });
                self.stages.clone().into_any_element()
            }
            (None, Tab::Ci) => {
                self.ci.update(cx, |ci, cx| ci.visit(cx));
                self.ci.clone().into_any_element()
            }
            (None, Tab::Terminal) => {
                let scope = TerminalScope::Workstream(ws.id.clone());
                self.terminal
                    .update(cx, |panel, cx| panel.show(vec![(scope, "Workstream".to_owned())], cx));
                self.terminal.clone().into_any_element()
            }
            (None, Tab::Desktop) => {
                self.desktop.update(cx, |desktop, cx| desktop.visit(&ws.id, cx));
                self.desktop.clone().into_any_element()
            }
            (None, Tab::Verify) => {
                let project = self.app.project(&ws.project_id).cloned();
                self.verify
                    .update(cx, |panel, _| panel.show(&ws.id, project.as_ref()));
                screen::tab_body("verify-tab")
                    .child(self.verify.clone())
                    .into_any_element()
            }
        };
        self.ci.update(cx, |ci, cx| ci.show(&ws, cx));
        let beside = verify::shows_steps(&ws.status)
            && self.current_tab() == Tab::Activity
            && self.others.element().is_none();
        let body = if beside {
            self.inspector
                .update(cx, |inspector, cx| inspector.show(&ws.id, false, cx));
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(div().flex_1().min_w(px(300.)).flex().flex_col().child(body))
                .child(self.inspector.clone())
                .into_any_element()
        } else {
            body
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_detail_head(&ws, cx))
            .children(self.render_watching(detail, cx))
            .child(body)
            .into_any_element()
    }

}

/// The workstream's own usage over all its runs, or the honest reason there
/// are none. It lives here now that the status bar popover lists only harness
/// accounts.
fn render_usage_line(detail: Option<&Detail>) -> AnyElement {
    let base = theme().base;
    let (line, tone) = match detail.map(|detail| &detail.usage) {
        Some(UsageState::Loaded(totals)) => (
            workstream_usage_line(totals.as_ref()),
            if workstream_usage_measured(totals.as_ref()) {
                base.dim
            } else {
                base.amber
            },
        ),
        Some(UsageState::Failed(error)) => (
            format!("Usage unavailable — {error}"),
            base.amber,
        ),
        Some(UsageState::Idle | UsageState::Loading) | None => {
            ("Loading recorded usage…".to_owned(), base.faint)
        }
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .child(div().text_color(color(base.faint)).child("Usage"))
        .child(div().min_w_0().text_color(color(tone)).child(line))
        .into_any_element()
}

/// One label/value fact row in the shipped detail layout.
/// How a run pays: its label, mode and where the decision came from.
fn billing_fact(billing: Option<(&str, &str, &str)>) -> AnyElement {
    let value = match billing {
        Some((label, mode, source)) => format!("{label} · {mode} ({source})"),
        None => "No billing mode was recorded.".to_owned(),
    };
    fact("Billing", div().child(value).into_any_element())
}

fn fact(label: impl Into<SharedString>, value: impl IntoElement) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(8.))
        .child(
            div()
                .w(px(140.))
                .flex_none()
                .text_size(px(12.))
                .text_color(color(base.faint))
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.5))
                .text_color(color(base.text))
                .child(value),
        )
        .into_any_element()
}

/// A bounded, scrollable well of exact text (a prompt, an artifact).
fn code_well(id: &'static str, text: String, max_h: f32) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .max_h(px(max_h))
        .overflow_y_scroll()
        .child(code_block(text))
        .into_any_element()
}

/// A non-image attachment's name and size, so it is not silently omitted.
fn non_image_row(attachment: &SnapshotAttachment) -> AnyElement {
    let base = theme().base;
    let size = if attachment.size >= 1024 {
        format!("{:.1} KB", attachment.size as f64 / 1024.0)
    } else {
        format!("{} B", attachment.size)
    };
    div()
        .text_size(px(12.))
        .text_color(color(base.dim))
        .child(format!(
            "{} · {} · {}",
            attachment.name, attachment.mime_type, size
        ))
        .into_any_element()
}
