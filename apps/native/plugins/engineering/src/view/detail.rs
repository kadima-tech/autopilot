//! The workstream detail: its header and actions, the Activity / Changes /
//! Memory tabs, and the writes and reads behind them.

use super::{EngineeringScreen, Tab};
use autopilot_kit::cards::hint;
use crate::backend::WorkstreamBackend;
use autopilot_kit::screen;
use autopilot_kit::screen::section_head;
use autopilot_chat::{ApiChatSource, ChatView};
use autopilot_shared::actions::{self, ActionContext, ActionKind, Command};
use autopilot_shared::api::{command_outcome, ChangeRequest, Diff, Workstream};
use autopilot_shared::images::AttachmentRef;
use autopilot_shared::memory::WorkerMemoryContext;
use autopilot_shared::task_snapshot::{Target, WorkstreamTaskSnapshot};
use autopilot_plugin::{intents, Intent};
use autopilot_ui::images::{self, thumbnail};
use autopilot_ui::markdown;
use autopilot_shared::present::{self, parse_patch, ParsedDiff};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{
    diff_row, mono, Banner, Button, ButtonVariant, EmptyNote, ImageViewer, Pill, Tabs,
};
use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, App, ClickEvent, Context, Entity, FontWeight,
    SharedString, Window,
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

/// The run-start ticket the Task tab shows.
pub(super) enum TaskState {
    Idle,
    Loading,
    Loaded(WorkstreamTaskSnapshot),
    Failed(String),
}

pub(super) struct Detail {
    pub(super) workstream_id: String,
    pub(super) chat: Entity<ChatView<ApiChatSource>>,
    pub(super) backend: Arc<WorkstreamBackend>,
    pub(super) diff: DiffState,
    pub(super) diff_stale: bool,
    pub(super) task: TaskState,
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
            diff_stale: false,
            task: TaskState::Idle,
            memory: None,
            memory_loading: false,
            memory_error: None,
            change: None,
            change_error: None,
            busy: None,
            action_error: None,
            action_note: None,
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
        actions::primary_action(&context)
    }

    pub(super) fn load_diff(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if matches!(detail.diff, DiffState::Loading) {
            return;
        }
        detail.diff = DiffState::Loading;
        detail.diff_stale = false;
        let id = detail.workstream_id.clone();
        let request_id = id.clone();
        self.fetch(
            cx,
            move |client| client.workstream_diff(&request_id),
            move |this, result, _cx| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.diff = match result {
                    Ok(diff) => {
                        let parsed = Rc::new(parse_patch(&diff.patch));
                        DiffState::Loaded {
                            diff: Rc::new(diff),
                            parsed,
                        }
                    }
                    Err(error) => DiffState::Failed(error.to_string()),
                };
            },
        );
    }

    /// Open or close the command inspector. Opening it shows Activity beside it
    /// and reads the work's steps again, since the run may have changed them.
    pub(super) fn set_inspector(&mut self, open: bool, cx: &mut Context<Self>) {
        self.inspector_open = open;
        if open {
            self.set_tab(Tab::Activity, cx);
            if let Some(id) = self.selected.clone() {
                self.inspector.update(cx, |inspector, cx| inspector.show(&id, true, cx));
            }
        }
        cx.notify();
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
        let mut sub = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(color(theme().base.dim))
            .child(Pill::new(
                ws.status.clone(),
                present::status_label(&ws.status).to_owned(),
            ))
            .when(ws.archived, |el| {
                el.child(Pill::new("archived", "Archived"))
            })
            .child(mono(ws.branch.clone()))
            .when_some(
                ws.latest_run.as_ref().and_then(|run| run.base_label()),
                |el, label| el.child(mono(label)),
            );
        if let Some(session) = present::session_label(ws) {
            sub = sub.child(session);
        }
        if ws.stats.files_changed > 0 {
            sub = sub.child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(format!("{} files", ws.stats.files_changed))
                    .child(
                        div()
                            .text_color(color(theme().base.green))
                            .child(format!("+{}", ws.stats.additions)),
                    )
                    .child(
                        div()
                            .text_color(color(theme().base.red))
                            .child(format!("−{}", ws.stats.deletions)),
                    ),
            );
        }
        let tests = ws.stats.tests_passed + ws.stats.tests_failed;
        if tests > 0 {
            let failed = if ws.stats.tests_failed > 0 {
                format!(", {} failed", ws.stats.tests_failed)
            } else {
                String::new()
            };
            sub = sub.child(format!("{} passed{failed}", ws.stats.tests_passed));
        }
        if let Some(number) = ws.pr_number {
            sub = sub.child(
                div()
                    .text_color(color(theme().base.accent))
                    .child(format!("PR #{number}")),
            );
        }

        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(20.))
            .pt(px(12.))
            .border_b_1()
            .border_color(color(theme().base.line))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(ws.title.clone()),
                            )
                            .child(sub),
                    )
                    .child(self.render_head_actions(ws, cx)),
            )
            .children(self.render_action_status())
            .children(self.render_stopped_banner(ws, cx))
            .child({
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
            })
    }

    pub(super) fn render_head_actions(
        &self,
        ws: &Workstream,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.detail.as_ref().and_then(|d| d.busy.clone());
        let idle = busy.is_none();
        let primary = self.primary_action(ws).map(|action| {
            let pending = busy.as_deref() == Some("primary");
            let variant = match action.kind {
                ActionKind::Cancel => ButtonVariant::Plain,
                _ => ButtonVariant::Primary,
            };
            Button::new("primary-action", action.label.clone())
                .variant(variant)
                .pending(pending)
                .disabled(!idle || action.disabled)
                // Clicking a disabled action explains why, like the web's banner.
                .explains_when_disabled()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx)))
        });
        let archived = ws.archived;
        let archive_label = if archived { "Restore" } else { "Archive" };
        let id = ws.id.clone();
        div()
            .flex()
            .flex_none()
            .gap(px(6.))
            .children(primary)
            .child(
                Button::new("archive", archive_label)
                    .pending(busy.as_deref() == Some("archive"))
                    .disabled(!idle)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.run_command("archive", Command::archive(&id, !archived), cx)
                    })),
            )
            .child(self.ci.update(cx, |ci, cx| ci.entry(cx)))
            .child(
                Button::new("verify-open", "Verify")
                    .when(self.inspector_open, |button| button.accent())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.set_inspector(!this.inspector_open, cx)
                    })),
            )
            .children(self.render_fork_button(ws, cx))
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

    pub(super) fn render_changes(&self, detail: &Detail) -> AnyElement {
        let (diff, parsed) = match &detail.diff {
            DiffState::Idle | DiffState::Loading => {
                return EmptyNote::new("Loading changes…".to_owned()).into_any_element()
            }
            DiffState::Failed(error) => {
                return EmptyNote::new(format!("Could not load the diff: {error}"))
                    .into_any_element()
            }
            DiffState::Loaded { diff, parsed } => (diff.clone(), parsed.clone()),
        };
        if let Some(error) = diff.error.clone() {
            return EmptyNote::new(error).into_any_element();
        }
        if diff.patch.trim().is_empty() {
            return EmptyNote::new(
                diff.note
                    .clone()
                    .unwrap_or_else(|| "No changes on this branch yet.".to_owned()),
            )
            .into_any_element();
        }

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
            .child(format!(
                "{} files",
                diff.files.max(parsed.files.len() as i64)
            ))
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
            .when(detail.diff_stale, |el| {
                el.child(
                    div()
                        .text_color(color(theme().base.amber))
                        .child("updating…"),
                )
            });

        let lines = parsed.clone();
        let list = uniform_list(
            "diff",
            parsed.lines.len(),
            move |range: Range<usize>, _window, _cx| {
                range.map(|ix| diff_row(&lines, ix)).collect::<Vec<_>>()
            },
        )
        .track_scroll(self.diff_scroll.clone())
        .flex_1();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(summary)
            .child(list)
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
                    Ok(snapshot) => TaskState::Loaded(snapshot),
                    Err(error) => TaskState::Failed(error.to_string()),
                };
            },
        );
    }

    /// Show the owning surface for a ticket; the Task tab never edits one.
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
        let body = screen::tab_body("workstream-task");
        let snapshot = match &detail.task {
            TaskState::Idle | TaskState::Loading => {
                return body
                    .child(EmptyNote::new("Loading the run's ticket…"))
                    .into_any_element()
            }
            TaskState::Failed(error) => {
                return body
                    .child(Banner::error(format!(
                        "Could not load the run's ticket: {error}"
                    )))
                    .into_any_element()
            }
            TaskState::Loaded(snapshot) => snapshot,
        };
        let ticket = match snapshot.shown() {
            Ok(ticket) => ticket,
            Err(absent) => {
                return body
                    .child(EmptyNote::new(absent.message()))
                    .into_any_element()
            }
        };
        let project_id = ws.project_id.clone();

        let notice = snapshot.outdated_notice().map(|message| {
            let banner = Banner::warning(message);
            match &snapshot.current {
                Some(current) => {
                    let (id, design, project) =
                        (current.id.clone(), ticket.is_design(), project_id.clone());
                    banner.action(
                        Button::new("task-open-current", "Open current ticket").on_click(
                            cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.open_ticket(&id, design, &project)
                            }),
                        ),
                    )
                }
                None => banner,
            }
        });

        let description = ticket.visible_description();
        let description = if description.is_empty() {
            div()
                .child(EmptyNote::new("This ticket had no description."))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(markdown::render(&description, "task-description", &self.links))
                .into_any_element()
        };

        let relations = ticket.relations();
        let relations = (!relations.is_empty()).then(|| {
            let rows = relations.into_iter().enumerate().map(|(ix, relation)| {
                let value = match relation.target {
                    Some(target) => {
                        let project = project_id.clone();
                        Button::new(
                            SharedString::from(format!("task-relation-{ix}")),
                            relation.value,
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| match &target {
                            Target::Url(url) if url.starts_with("http") => cx.open_url(url),
                            Target::Url(_) => {}
                            Target::Task { id, design } => this.open_ticket(id, *design, &project),
                        }))
                        .into_any_element()
                    }
                    None => div().child(relation.value).into_any_element(),
                };
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(110.))
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(color(base.faint))
                            .child(relation.label),
                    )
                    .child(value)
            });
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(section_head("Relations", None))
                .children(rows)
        });

        let images = ticket.images();
        let attachments = (!images.is_empty()).then(|| {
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
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(section_head("Attachments", None))
                .child(div().flex().flex_wrap().gap(px(8.)).children(thumbs))
        });

        body.children(notice)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(16.))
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
            .child(section_head("Description", None))
            .child(description)
            .children(relations)
            .children(attachments)
            .into_any_element()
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
            (None, Tab::Changes) => self.render_changes(detail),
            (None, Tab::Memory) => self.render_memory(detail),
            (None, Tab::Verify) => {
                let project = self.app.project(&ws.project_id).cloned();
                self.verify
                    .update(cx, |panel, _| panel.show(&ws.id, project.as_ref()));
                screen::tab_body("verify-tab")
                    .child(self.verify.clone())
                    .into_any_element()
            }
        };
        let beside = self.inspector_open && self.current_tab() == Tab::Activity && self.others.element().is_none();
        let body = if beside {
            self.inspector
                .update(cx, |inspector, cx| inspector.show(&ws.id, false, cx));
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(div().flex_1().min_w_0().flex().flex_col().child(body))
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
            .child(body)
            .into_any_element()
    }
}
