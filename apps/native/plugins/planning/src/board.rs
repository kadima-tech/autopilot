mod card;
mod column;
mod detail;
mod discovery;
mod drag;
mod investigation;
mod references;
mod new_task;
mod toolbar;

use super::PlanningScreen;
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::command_outcome;
use autopilot_shared::design::ProjectTask;
use autopilot_shared::harness::HarnessSelection;
use autopilot_shared::present::now_seconds;
use autopilot_shared::planning::task_detail::FollowUpKind;
use autopilot_shared::planning::task_needs::TicketNeeds;
use autopilot_shared::planning::board::{
    board_view, overlay_moves, BoardFilters, DropPosition, TaskMove,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, Banner, Button, EmptyNote, InputEvent, KeyedList, TextInput};
use column::board_columns;
use discovery::DiscoveryForm;
use autopilot_ui::layer::{self, FocusBelow};
use new_task::{NewTaskDialog, NewTaskEvent, NEW_TASK_DIALOG};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, Focusable, KeyDownEvent, SharedString,
    Subscription, Window,
};
use std::cell::RefCell;
use std::collections::HashMap;

const COLUMN_WIDTH: f32 = 250.;

struct PendingMove {
    id: u64,
    mv: TaskMove,
    settled: Option<u64>,
}

pub struct BoardState {
    filters: BoardFilters,
    search: Entity<TextInput>,
    identity_open: bool,
    identity_error: Option<String>,
    viewer_name: Entity<TextInput>,
    viewer_email: Entity<TextInput>,
    viewer_id: Entity<TextInput>,
    owner: Option<(String, bool)>,
    owner_busy: bool,
    owner_error: Option<String>,
    owner_name: Entity<TextInput>,
    owner_email: Entity<TextInput>,
    owner_id: Entity<TextInput>,
    moves: Vec<PendingMove>,
    reads_started: u64,
    next_move: u64,
    server: Vec<ProjectTask>,
    dragging: Option<String>,
    drop_status: Option<&'static str>,
    drop_target: Option<(String, &'static str, DropPosition)>,
    error: Option<String>,
    notice: Option<String>,
    selected: Vec<String>,
    selecting: bool,
    focused: Option<String>,
    open: Option<String>,
    runs_expanded: bool,
    gallery_first: usize,
    viewer: Option<(Vec<autopilot_shared::images::AttachmentRef>, usize)>,
    viewer_focus: gpui::FocusHandle,
    focus_viewer: bool,
    return_focus: Option<gpui::FocusHandle>,
    pub(crate) viewport_width: f32,
    skip_open: bool,
    skip_busy: bool,
    skip_error: Option<String>,
    skip_reason: Entity<TextInput>,
    discovery: DiscoveryForm,
    worker: Option<(String, HarnessSelection)>,
    worker_busy: bool,
    worker_error: Option<String>,
    needs: crate::Loaded<TicketNeeds>,
    needs_open: bool,
    needs_busy: bool,
    needs_error: Option<String>,
    needs_draft: Entity<TextInput>,
    brief: crate::Loaded<Option<String>>,
    brief_expanded: bool,
    follow_up: Option<(String, FollowUpKind)>,
    follow_up_note: Entity<TextInput>,
    follow_up_error: Option<String>,
    follow_ups_sent: Vec<(String, String, FollowUpKind)>,
    new_task: Option<(Entity<NewTaskDialog>, Subscription)>,
    below_new_task: FocusBelow,
    lists: RefCell<HashMap<&'static str, KeyedList>>,
}

impl BoardState {
    pub fn new(cx: &mut Context<PlanningScreen>) -> Self {
        let search = cx.new(|cx| TextInput::new("Filter tasks…", cx));
        cx.observe(&search, |this, input, cx| {
            let query = input.read(cx).text().to_owned();
            if query != this.board.filters.query {
                this.board.filters.query = query;
                cx.emit(ScreenEvent::Changed);
                cx.notify();
            }
        })
        .detach();
        let field = |placeholder: &'static str, cx: &mut Context<PlanningScreen>| {
            cx.new(|cx| TextInput::new(placeholder, cx))
        };
        let viewer_name = field("e.g. Ada Lovelace", cx);
        let viewer_email = field("ada@example.com", cx);
        let viewer_id = field("Linear user id", cx);
        for input in [&viewer_name, &viewer_email, &viewer_id] {
            cx.subscribe(input, |this, _, _: &InputEvent, cx| this.save_identity(cx))
                .detach();
        }
        let owner_name = field("Unassigned", cx);
        let owner_email = field("Optional", cx);
        let owner_id = field("Linear user id — used when claiming or syncing", cx);
        for input in [&owner_name, &owner_email, &owner_id] {
            cx.subscribe(input, |this, _, _: &InputEvent, cx| this.save_owner(cx))
                .detach();
        }
        let skip_reason = field("Why this ticket does not need a design pass", cx);
        Self {
            filters: BoardFilters::default(),
            search,
            identity_open: false,
            identity_error: None,
            viewer_name,
            viewer_email,
            viewer_id,
            owner: None,
            owner_busy: false,
            owner_error: None,
            owner_name,
            owner_email,
            owner_id,
            moves: Vec::new(),
            reads_started: 0,
            next_move: 0,
            server: Vec::new(),
            dragging: None,
            drop_status: None,
            drop_target: None,
            error: None,
            notice: None,
            selected: Vec::new(),
            selecting: false,
            focused: None,
            open: None,
            runs_expanded: false,
            gallery_first: 0,
            viewer: None,
            viewer_focus: cx.focus_handle(),
            focus_viewer: false,
            return_focus: None,
            viewport_width: 900.,
            skip_open: false,
            skip_busy: false,
            skip_error: None,
            skip_reason,
            discovery: DiscoveryForm::new(),
            worker: None,
            worker_busy: false,
            worker_error: None,
            needs: crate::Loaded::default(),
            needs_open: false,
            needs_busy: false,
            needs_error: None,
            needs_draft: field("macos, xcode>=16", cx),
            brief: crate::Loaded::default(),
            brief_expanded: false,
            follow_up: None,
            follow_up_note: cx.new(|cx| TextInput::new("The note the project manager receives", cx).multiline(8).min_rows(3)),
            follow_up_error: None,
            follow_ups_sent: Vec::new(),
            new_task: None,
            below_new_task: FocusBelow::default(),
            lists: RefCell::default(),
        }
    }

    pub fn filters(&self) -> &BoardFilters {
        &self.filters
    }

    pub fn focus(&mut self, task: String) {
        self.focused = Some(task);
    }

    pub(super) fn read_started(&mut self) -> u64 {
        self.reads_started += 1;
        self.reads_started
    }

    pub(super) fn reconcile(&mut self, server: &[ProjectTask], seq: u64) -> Vec<ProjectTask> {
        self.moves.retain(|m| m.settled.is_none_or(|at| at >= seq));
        self.server = server.to_vec();
        self.shown()
    }

    fn shown(&self) -> Vec<ProjectTask> {
        let moves: Vec<TaskMove> = self.moves.iter().map(|m| m.mv.clone()).collect();
        overlay_moves(&self.server, &moves)
    }

    pub(super) fn next_move_id(&mut self) -> u64 {
        self.next_move += 1;
        self.next_move
    }

    pub(super) fn refuse(&mut self, id: u64) -> Vec<ProjectTask> {
        self.moves.retain(|m| m.id != id);
        self.shown()
    }

    fn end_drag(&mut self) {
        self.dragging = None;
        self.drop_status = None;
        self.drop_target = None;
    }
}

fn set_text(input: &Entity<TextInput>, text_: &str, cx: &mut Context<PlanningScreen>) {
    let text_ = text_.to_owned();
    input.update(cx, |input, cx| input.set_text(text_, cx));
}

fn read(input: &Entity<TextInput>, cx: &Context<PlanningScreen>) -> String {
    input.read(cx).text().to_owned()
}

fn field(label: &'static str, input: &Entity<TextInput>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .text_size(text::small())
        .text_color(color(theme().base.dim))
        .child(label)
        .child(input.clone())
        .into_any_element()
}

fn icon_button(
    id: SharedString,
    glyph: &'static str,
    title_: String,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let base = theme().base;
    div()
        .id(id)
        .flex_none()
        .w(px(18.))
        .h(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_size(px(11.))
        .text_color(color(base.faint))
        .tooltip(tooltip(title_))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                .on_click(on_click)
        })
        .when(!enabled, |el| el.opacity(0.35))
        .child(glyph)
        .into_any_element()
}

impl PlanningScreen {
    pub fn board_filters(&self) -> &BoardFilters {
        self.board.filters()
    }

    pub fn with_board_filters(mut self, filters: BoardFilters, cx: &mut Context<Self>) -> Self {
        set_text(&self.board.search, &filters.query, cx);
        self.board.filters = filters;
        self
    }

    fn set_filters(&mut self, change: impl FnOnce(&mut BoardFilters), cx: &mut Context<Self>) {
        change(&mut self.board.filters);
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    pub fn show_new_task(&mut self, column: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if let Some((dialog, _)) = &self.board.new_task {
            if layer::raise(NEW_TASK_DIALOG, window, cx) {
                let title = dialog.focus_handle(cx);
                self.board.below_new_task.take(&title, window, cx);
            }
            return;
        }
        let client = self.client.clone();
        let dialog = cx.new(|cx| NewTaskDialog::new(client, project, column, cx));
        self.board.below_new_task.take(&dialog.focus_handle(cx), window, cx);
        let subscription = cx.subscribe_in(&dialog, window, |this, _, event: &NewTaskEvent, window, cx| {
            this.board.new_task = None;
            this.board.below_new_task.give_back(NEW_TASK_DIALOG, None, window, cx);
            if let NewTaskEvent::Created { tasks } = event {
                if tasks.is_empty() {
                    this.load_tasks(cx);
                } else {
                    let seq = this.board.read_started();
                    this.tasks.value = Some(this.board.reconcile(tasks, seq));
                    this.tasks.error = None;
                }
            }
            cx.notify();
        });
        self.board.new_task = Some((dialog, subscription));
        cx.notify();
    }

    fn task(&self, id: &str) -> Option<&ProjectTask> {
        self.tasks.value.as_ref()?.iter().find(|t| t.id == id)
    }

    fn board_command(
        &mut self,
        kind: &'static str,
        payload: serde_json::Value,
        fallback: &'static str,
        done: impl FnOnce(&mut Self, Result<(), String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        screen::fetch(
            &self.client,
            cx,
            move |client| client.command(kind, payload),
            move |this, result, cx| {
                done(this, command_outcome(result, fallback).map(|_| ()), cx);
                this.load_tasks(cx);
            },
        );
    }

    pub(super) fn render_board(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = self.project.clone() else {
            return EmptyNote::new("Choose a project to see its board.").into_any_element();
        };
        let Some(tasks) = &self.tasks.value else {
            return screen::tab_body("planning-board")
                .child(EmptyNote::new(match &self.tasks.error {
                    Some(error) => format!("Could not load the board: {error}"),
                    None => "Loading the board…".to_owned(),
                }))
                .into_any_element();
        };
        if let Some(id) = self.board.open.clone() {
            return self.render_task_detail(&id, cx);
        }
        let filters = self.board.filters.clone();
        let view = board_view(tasks, &project, &self.project_name(), &filters, now_seconds());
        let banners = self
            .board
            .error
            .clone()
            .map(|error| {
                Banner::error(error).action(Button::new("board-error-dismiss", "Dismiss").on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.board.error = None;
                        cx.notify();
                    }),
                ))
            })
            .or_else(|| {
                self.board.notice.clone().map(|notice| {
                    Banner::neutral(notice).action(
                        Button::new("board-notice-dismiss", "Dismiss").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.board.notice = None;
                                cx.notify();
                            },
                        )),
                    )
                })
            });
        let positions: HashMap<&str, usize> = tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id.as_str(), index))
            .collect();
        let columns: Vec<AnyElement> = view
            .columns
            .iter()
            .map(|column| self.render_column(column, &positions, &filters, cx))
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.board.selecting {
                    this.set_selecting(false, cx);
                }
            }))
            .child(self.render_board_head(&view, &filters, cx))
            .child(self.render_scope_bar(&view, &filters, cx))
            .when(self.board.identity_open, |el| {
                el.child(self.render_identity(cx))
            })
            .when_some(banners, |el, banner| {
                el.child(div().flex_none().px(px(20.)).pb(px(8.)).child(banner))
            })
            .children(
                screen::refresh_row(self.tasks.refreshing, self.tasks.error.as_deref())
                    .map(|note| div().flex_none().px(px(20.)).pb(px(8.)).child(note)),
            )
            .when(view.shown == 0, |el| {
                el.child(self.render_empty(&view, &filters, cx))
            })
            .child(board_columns(columns))
            .child(self.render_references(tasks, cx))
            .children(self.board.new_task.as_ref().map(|(dialog, _)| dialog.clone()))
            .into_any_element()
    }
}
