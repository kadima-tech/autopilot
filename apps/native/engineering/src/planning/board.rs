//! The Planning screen's Board tab, a port of the web's `ProjectTaskBoard`
//! for the selected project: search, the design-blocked and ignored reveals,
//! the scoped views with "who you are", cards that drag between and within
//! columns (or move with their ← ↑ ↓ → buttons), and each card's owner.
//! Moves post `projectTask.reorder` with the full destination order and show
//! at once; a refusal restores the board and says why.

use super::PlanningScreen;
use crate::cards::{hint, title};
use crate::screen::{self, section_head, ScreenEvent};
use autopilot_shared::api::ApiResult;
use autopilot_shared::design::{workstream_tone, BoardColumn, ProjectTask, TaskAssignee};
use autopilot_shared::planning::board::{
    apply_move, assign_payload, assignee_initials, assignee_title, blocked_label, board_view,
    card_drop, column_drop, column_empty, ignorable, ignore_payload, move_outcome, move_status,
    move_status_title, reorder_payload, step, tracker_label, BoardFilters, BoardScope, BoardView,
    BoardViewer, DropPosition, TaskMove,
};
use autopilot_shared::present::Tone;
use autopilot_ui::theme::{color, text, theme, translucent};
use autopilot_ui::{
    Banner, Button, Chip, Count, DotTone, EmptyNote, InputEvent, StatusDot, Tag, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, ClickEvent, Context, DragMoveEvent, Entity,
    FontWeight, SharedString, Window,
};

const COLUMN_WIDTH: f32 = 250.;

/// Keep a scroll container on the axis it actually scrolls.
///
/// GPUI otherwise moves a horizontal-only container sideways from a vertical
/// wheel delta (and a vertical-only one down from a sideways swipe). The board
/// nests the two, so without this a trackpad scroll down a column also slid the
/// whole board sideways. Matching the web, each container now only consumes its
/// own axis.
fn scroll_on_own_axis<E: Styled>(mut element: E) -> E {
    element.style().restrict_scroll_to_axis = Some(true);
    element
}

/// The board's horizontal strip of columns.
fn board_columns(columns: Vec<AnyElement>) -> impl Styled + IntoElement {
    scroll_on_own_axis(
        div()
            .id("planning-board-columns")
            .flex_1()
            .min_h_0()
            .w_full()
            .min_w_0()
            .overflow_x_scroll()
            .flex()
            .gap(px(8.))
            .px(px(20.))
            .pb(px(12.))
            .children(columns),
    )
}

fn dot(tone: Tone) -> DotTone {
    match tone {
        Tone::Green => DotTone::Live,
        Tone::Red => DotTone::Error,
        Tone::Amber => DotTone::Warning,
        Tone::Accent => DotTone::Accent,
        _ => DotTone::Idle,
    }
}

/// `.board-column-dot.<status>`.
fn column_dot(status: &str) -> u32 {
    let base = theme().base;
    match status {
        "backlog" => 0x71828c,
        "planned" => 0x7f8fb8,
        "in_progress" => base.accent,
        "in_review" => base.violet,
        "done" => base.green,
        _ => base.faint,
    }
}

fn tip(text_: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    autopilot_ui::tooltip(text_)
}

/// What a dragged card carries, and the preview under the pointer.
#[derive(Debug, Clone)]
pub struct CardDrag {
    id: String,
    title: String,
    column: &'static str,
}

impl Render for CardDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .w(px(COLUMN_WIDTH - 16.))
            .flex()
            .flex_col()
            .gap(px(3.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.accent))
            .bg(color(base.panel_3))
            .opacity(0.92)
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .text_size(text::badge())
                    .text_color(color(base.faint))
                    .child(format!("From {}", self.column)),
            )
    }
}

/// The board's own state inside the Planning screen.
pub struct BoardState {
    filters: BoardFilters,
    search: Entity<TextInput>,
    identity_open: bool,
    identity_error: Option<String>,
    viewer_name: Entity<TextInput>,
    viewer_email: Entity<TextInput>,
    viewer_id: Entity<TextInput>,
    /// The card whose owner editor is open, and whether its form shows.
    owner: Option<(String, bool)>,
    owner_busy: bool,
    owner_error: Option<String>,
    owner_name: Entity<TextInput>,
    owner_email: Entity<TextInput>,
    owner_id: Entity<TextInput>,
    dragging: Option<String>,
    drop_status: Option<&'static str>,
    drop_target: Option<(String, &'static str, DropPosition)>,
    error: Option<String>,
    notice: Option<String>,
}

fn status_key(status: &str) -> &'static str {
    autopilot_shared::design::BOARD_COLUMNS
        .iter()
        .find(|c| c.status == status)
        .map(|c| c.status)
        .unwrap_or("")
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
            dragging: None,
            drop_status: None,
            drop_target: None,
            error: None,
            notice: None,
        }
    }

    pub fn filters(&self) -> &BoardFilters {
        &self.filters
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

/// A `.icon-btn.tiny` with a glyph and a tooltip.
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
        .tooltip(tip(title_))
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

    fn open_identity(&mut self, cx: &mut Context<Self>) {
        let viewer = self.board.filters.viewer.clone().unwrap_or_default();
        set_text(&self.board.viewer_name, &viewer.name, cx);
        set_text(
            &self.board.viewer_email,
            viewer.email.as_deref().unwrap_or(""),
            cx,
        );
        set_text(
            &self.board.viewer_id,
            viewer.id.as_deref().unwrap_or(""),
            cx,
        );
        self.board.identity_error = None;
        self.board.identity_open = true;
        cx.notify();
    }

    fn save_identity(&mut self, cx: &mut Context<Self>) {
        let viewer = BoardViewer::new(
            &read(&self.board.viewer_name, cx),
            &read(&self.board.viewer_email, cx),
            &read(&self.board.viewer_id, cx),
        );
        match viewer {
            None => {
                self.board.identity_error = Some(
                    "A name is required so the board can tell which tickets are yours.".into(),
                );
                cx.notify();
            }
            Some(viewer) => {
                self.board.identity_open = false;
                self.set_filters(|f| f.viewer = Some(viewer), cx);
            }
        }
    }

    fn clear_identity(&mut self, cx: &mut Context<Self>) {
        self.board.identity_open = false;
        self.set_filters(
            |f| {
                f.viewer = None;
                if f.scope == BoardScope::Mine {
                    f.scope = BoardScope::All;
                }
            },
            cx,
        );
    }

    fn task(&self, id: &str) -> Option<&ProjectTask> {
        self.tasks.value.as_ref()?.iter().find(|t| t.id == id)
    }

    /// Move a card: show it at once, post the full destination order, and
    /// put the board back if the server refuses.
    fn move_task(&mut self, mv: TaskMove, cx: &mut Context<Self>) {
        self.board.end_drag();
        let Some(previous) = self.tasks.value.clone() else {
            return;
        };
        let Some((next, ordered)) = apply_move(&previous, &mv) else {
            return;
        };
        let design = self.task(&mv.task_id).is_some_and(|t| t.kind == "design");
        self.tasks.value = Some(next);
        self.board.error = None;
        self.board.notice = None;
        let payload = reorder_payload(&mv, &ordered);
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.command("projectTask.reorder", payload),
            move |this, result, cx| {
                match result {
                    Ok(response) if response.ok => {
                        this.board.notice = move_outcome(response.result.as_ref(), design);
                    }
                    Ok(response) => {
                        this.tasks.value = Some(previous);
                        this.board.error = Some(format!(
                            "Could not move the card. {}",
                            response.error.unwrap_or_else(|| {
                                "The board changed before the move was saved.".to_owned()
                            })
                        ));
                    }
                    Err(_) => {
                        this.tasks.value = Some(previous);
                        this.board.error =
                            Some("Could not save the move. The board was restored.".to_owned());
                    }
                }
                this.load_tasks(cx);
            },
        );
    }

    fn drop_on_card(&mut self, moving: &str, target: &str, cx: &mut Context<Self>) {
        let position = match &self.board.drop_target {
            Some((id, _, position)) if id == target => *position,
            _ => DropPosition::After,
        };
        let mv = self.tasks.value.as_ref().and_then(|tasks| {
            let target = tasks.iter().find(|t| t.id == target)?;
            card_drop(tasks, moving, target, position)
        });
        match mv {
            Some(mv) => self.move_task(mv, cx),
            None => {
                self.board.end_drag();
                cx.notify();
            }
        }
    }

    /// Send a board command, show its refusal on the board, and re-read.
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
            move |this, result: ApiResult<_>, cx| {
                let outcome = match result {
                    Ok(response) if response.ok => Ok(()),
                    Ok(response) => Err(response.error.unwrap_or_else(|| fallback.to_owned())),
                    Err(error) => Err(error.message()),
                };
                done(this, outcome, cx);
                this.load_tasks(cx);
            },
        );
    }

    fn toggle_ignored(&mut self, id: String, ignored: bool, cx: &mut Context<Self>) {
        self.board_command(
            "projectTask.ignore",
            ignore_payload(&id, ignored),
            "Could not change whether this ticket is ignored.",
            |this, outcome, _| this.board.error = outcome.err(),
            cx,
        );
    }

    fn open_owner(&mut self, id: String, cx: &mut Context<Self>) {
        if self
            .board
            .owner
            .as_ref()
            .is_some_and(|(open, _)| *open == id)
        {
            self.board.owner = None;
            cx.notify();
            return;
        }
        let assignee = self
            .task(&id)
            .and_then(|t| t.assignee.clone())
            .unwrap_or_default();
        set_text(&self.board.owner_name, &assignee.name, cx);
        set_text(
            &self.board.owner_email,
            assignee.email.as_deref().unwrap_or(""),
            cx,
        );
        set_text(
            &self.board.owner_id,
            assignee.id.as_deref().unwrap_or(""),
            cx,
        );
        self.board.owner = Some((id, false));
        self.board.owner_error = None;
        cx.notify();
    }

    fn assign(&mut self, assignee: Option<TaskAssignee>, cx: &mut Context<Self>) {
        let Some((id, _)) = self.board.owner.clone() else {
            return;
        };
        if self.board.owner_busy {
            return;
        }
        self.board.owner_busy = true;
        self.board.owner_error = None;
        cx.notify();
        self.board_command(
            "projectTask.assign",
            assign_payload(&id, assignee.as_ref()),
            "Could not update the owner.",
            |this, outcome, _| {
                this.board.owner_busy = false;
                match outcome {
                    Ok(()) => this.board.owner = None,
                    Err(error) => this.board.owner_error = Some(error),
                }
            },
            cx,
        );
    }

    fn save_owner(&mut self, cx: &mut Context<Self>) {
        if !self.board.owner.as_ref().is_some_and(|(_, form)| *form) {
            return;
        }
        match BoardViewer::new(
            &read(&self.board.owner_name, cx),
            &read(&self.board.owner_email, cx),
            &read(&self.board.owner_id, cx),
        ) {
            Some(owner) => self.assign(Some(owner.assignee()), cx),
            None => {
                self.board.owner_error =
                    Some("An owner needs a name. Use Unassign to clear it.".into());
                cx.notify();
            }
        }
    }

    fn hover_card(
        &mut self,
        id: &str,
        status: &'static str,
        position: DropPosition,
        cx: &mut Context<Self>,
    ) {
        let target = Some((id.to_owned(), status, position));
        if self.board.drop_target != target || self.board.drop_status != Some(status) {
            self.board.drop_target = target;
            self.board.drop_status = Some(status);
            cx.notify();
        }
    }

    fn hover_column(&mut self, status: &'static str, inside: bool, cx: &mut Context<Self>) {
        let before = (self.board.drop_status, self.board.drop_target.clone());
        if inside {
            self.board.drop_status = Some(status);
            if self
                .board
                .drop_target
                .as_ref()
                .is_some_and(|(_, s, _)| *s != status)
            {
                self.board.drop_target = None;
            }
        } else if self.board.drop_status == Some(status) {
            self.board.drop_status = None;
            if self
                .board
                .drop_target
                .as_ref()
                .is_some_and(|(_, s, _)| *s == status)
            {
                self.board.drop_target = None;
            }
        }
        if before != (self.board.drop_status, self.board.drop_target.clone()) {
            cx.notify();
        }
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
        let filters = self.board.filters.clone();
        let view = board_view(tasks, &project, &self.project_name(), &filters);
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
        let columns: Vec<AnyElement> = view
            .columns
            .iter()
            .map(|column| self.render_column(column, &filters, cx))
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.render_board_head(&view, &filters, cx))
            .child(self.render_scope_bar(&view, &filters, cx))
            .when(self.board.identity_open, |el| {
                el.child(self.render_identity(cx))
            })
            .when_some(banners, |el, banner| {
                el.child(div().flex_none().px(px(20.)).pb(px(8.)).child(banner))
            })
            .when(view.shown == 0, |el| {
                el.child(self.render_empty(&view, &filters, cx))
            })
            .child(board_columns(columns))
            .into_any_element()
    }

    fn render_board_head(
        &self,
        view: &BoardView,
        filters: &BoardFilters,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .pt(px(12.))
            .pb(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(section_head("Planning board", None))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(if view.hidden_blocked > 0 {
                                base.amber
                            } else {
                                base.faint
                            }))
                            .child(view.summary()),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .w(px(210.))
                    .flex_none()
                    .child(self.board.search.clone()),
            )
            .child(
                Chip::new("Blocked by design")
                    .count(view.blocked)
                    .active(filters.show_design_blocked)
                    .on_click(
                        "board-blocked",
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_filters(|f| f.show_design_blocked = !f.show_design_blocked, cx)
                        }),
                    ),
            )
            .child(
                Chip::new("Ignored")
                    .count(view.ignored)
                    .active(filters.show_ignored)
                    .on_click(
                        "board-ignored",
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_filters(|f| f.show_ignored = !f.show_ignored, cx)
                        }),
                    ),
            )
            .child(
                Button::new("board-web", "New task in web").on_click(
                    cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ScreenEvent::OpenInWeb)),
                ),
            )
            .into_any_element()
    }

    fn render_scope_bar(
        &self,
        view: &BoardView,
        filters: &BoardFilters,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let scopes = BoardScope::ALL.iter().map(|scope| {
            let scope = *scope;
            div()
                .id(SharedString::from(format!(
                    "board-scope-tip-{}",
                    scope.index()
                )))
                .tooltip(tip(scope.title()))
                .child(
                    Chip::new(scope.label())
                        .small()
                        .count(view.scope_counts[scope.index()])
                        .active(filters.scope == scope)
                        .on_click(
                            SharedString::from(format!("board-scope-{}", scope.index())),
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.set_filters(|f| f.scope = scope, cx)
                            }),
                        ),
                )
        });
        let identity = match &filters.viewer {
            Some(viewer) => format!("You: {}", viewer.name),
            None => "Set who you are".to_owned(),
        };
        let identity_tip = match &filters.viewer {
            Some(viewer) => format!("My work matches tickets assigned to {}", viewer.name),
            None => "Tell the board who you are so My work can find your tickets".to_owned(),
        };
        div()
            .flex_none()
            .mx(px(20.))
            .mb(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(translucent(base.panel))
            .child(
                div()
                    .px(px(3.))
                    .text_size(px(9.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(base.faint))
                    .child("VIEW"),
            )
            .children(scopes)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .pl(px(3.))
                    .text_size(px(10.5))
                    .text_color(color(if filters.scope == BoardScope::All {
                        base.faint
                    } else {
                        base.dim
                    }))
                    .child(view.scope_note(filters.scope)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("board-identity-tip")
                    .tooltip(tip(identity_tip))
                    .child(
                        Chip::new(identity)
                            .small()
                            .active(filters.viewer.is_some())
                            .on_click(
                                "board-identity",
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    if this.board.identity_open {
                                        this.board.identity_open = false;
                                        cx.notify();
                                    } else {
                                        this.open_identity(cx);
                                    }
                                }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_identity(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let has_viewer = self.board.filters.viewer.is_some();
        div()
            .flex_none()
            .mx(px(20.))
            .mb(px(8.))
            .flex()
            .flex_col()
            .gap(px(7.))
            .p(px(10.))
            .max_w(px(420.))
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(title("Who you are"))
                    .child(div().flex_1())
                    .child(icon_button(
                        "board-identity-close".into(),
                        "×",
                        "Close identity settings".into(),
                        true,
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.board.identity_open = false;
                            cx.notify();
                        }),
                    )),
            )
            .child(hint(
                "The board has no sign-in. This stays on this Mac and is matched to a ticket's owner by tracker id, then email, then name.",
            ))
            .child(field("Your name", &self.board.viewer_name))
            .child(field("Email (optional)", &self.board.viewer_email))
            .child(field("Tracker user id (optional)", &self.board.viewer_id))
            .when_some(self.board.identity_error.clone(), |el, error| {
                el.child(div().text_size(text::small()).text_color(color(base.red)).child(error))
            })
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(Button::new("board-identity-save", "Save identity").primary().on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.save_identity(cx)),
                    ))
                    .when(has_viewer, |el| {
                        el.child(Button::new("board-identity-clear", "Clear").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.clear_identity(cx)),
                        ))
                    }),
            )
            .into_any_element()
    }

    fn render_empty(
        &self,
        view: &BoardView,
        filters: &BoardFilters,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        div()
            .flex_none()
            .mx(px(20.))
            .mb(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(9.))
            .border_1()
            .border_dashed()
            .border_color(color(base.line))
            .text_size(text::small())
            .text_color(color(base.dim))
            .child(div().flex_1().child(view.empty_message(filters)))
            .when(
                filters.scope == BoardScope::Mine && filters.viewer.is_none(),
                |el| {
                    el.child(
                        Button::new("board-empty-identity", "Set who you are").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.open_identity(cx)),
                        ),
                    )
                },
            )
            .when(view.hidden_ignored > 0, |el| {
                el.child(
                    Button::new("board-empty-ignored", "Show ignored").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.set_filters(|f| f.show_ignored = true, cx)
                        },
                    )),
                )
            })
            .when(filters.scope != BoardScope::All, |el| {
                el.child(
                    Button::new("board-empty-all", "Show everyone").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.set_filters(|f| f.scope = BoardScope::All, cx)
                        },
                    )),
                )
            })
            .into_any_element()
    }

    fn render_column(
        &self,
        column: &autopilot_shared::planning::board::ColumnView,
        filters: &BoardFilters,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let BoardColumn { status, label, .. } = column.column;
        let dragging = cx.has_active_drag() && self.board.dragging.is_some();
        let active = dragging && self.board.drop_status == Some(status);
        let count = column.tasks.len();
        let count_tip = if column.hidden_by_scope > 0 {
            format!(
                "{count} shown after {}; {} hidden by this view",
                filters.scope.label(),
                column.hidden_by_scope
            )
        } else {
            format!("{count} in {label}")
        };
        let cards: Vec<AnyElement> = column
            .tasks
            .iter()
            .map(|task| self.render_card(task, &column.tasks, cx))
            .collect();
        div()
            .id(SharedString::from(format!("board-column-{status}")))
            .w(px(COLUMN_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .rounded(px(9.))
            .border_1()
            .border_color(color(if active { base.accent } else { base.line_soft }))
            .bg(color(if active { base.panel_3 } else { base.panel }))
            .on_drag_move::<CardDrag>(cx.listener(
                move |this, event: &DragMoveEvent<CardDrag>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    this.hover_column(status, inside, cx);
                },
            ))
            .on_drop(cx.listener(move |this, drag: &CardDrag, _, cx| {
                this.move_task(column_drop(&drag.id, status), cx);
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .px(px(10.))
                    .pt(px(9.))
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(color(base.line_soft))
                    .child(
                        div()
                            .flex_none()
                            .size(px(7.))
                            .rounded(px(4.))
                            .bg(color(column_dot(status))),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.))
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("board-count-{status}")))
                            .tooltip(tip(count_tip))
                            .child(Count::new(count)),
                    )
                    .when(column.hidden_by_scope > 0, |el| {
                        el.child(
                            div()
                                .px(px(5.))
                                .rounded(px(999.))
                                .border_1()
                                .border_dashed()
                                .border_color(color(base.line))
                                .text_size(text::badge())
                                .text_color(color(base.faint))
                                .child(format!("+{}", column.hidden_by_scope)),
                        )
                    }),
            )
            .child(scroll_on_own_axis(
                div()
                    .id(SharedString::from(format!("board-body-{status}")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(8.))
                    .when(count == 0, |el| {
                        el.child(
                            div()
                                .mx(px(2.))
                                .my(px(4.))
                                .px(px(8.))
                                .py(px(14.))
                                .rounded(px(7.))
                                .border_1()
                                .border_dashed()
                                .border_color(color(base.line_soft))
                                .text_size(px(11.))
                                .text_color(color(base.faint))
                                .flex()
                                .justify_center()
                                .child(column_empty(filters, &column.column)),
                        )
                    })
                    .children(cards),
            ))
            .into_any_element()
    }

    fn render_card(
        &self,
        task: &ProjectTask,
        column: &[&ProjectTask],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let id = task.id.clone();
        let status = status_key(&task.status);
        let group = SharedString::from(format!("board-card-{id}"));
        let drag_active = cx.has_active_drag();
        let dragging = drag_active && self.board.dragging.as_deref() == Some(id.as_str());
        let insertion = self
            .board
            .drop_target
            .as_ref()
            .filter(|(target, _, _)| drag_active && *target == id && !dragging)
            .map(|(_, _, position)| *position);
        let blocked = blocked_label(task);
        let can_ignore = ignorable(task);
        let ignored = can_ignore && task.ignored;
        let owner_open = self
            .board
            .owner
            .as_ref()
            .filter(|(open, _)| *open == id)
            .map(|(_, form)| *form);

        let move_button = |key: &'static str,
                           glyph: &'static str,
                           title_: String,
                           mv: Option<TaskMove>,
                           cx: &mut Context<Self>| {
            let enabled = mv.is_some();
            icon_button(
                SharedString::from(format!("board-{key}-{id}")),
                glyph,
                title_,
                enabled,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(mv) = mv.clone() {
                        this.move_task(mv, cx);
                    }
                }),
            )
        };
        let controls = div()
            .flex()
            .flex_none()
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.))
            .child(move_button(
                "left",
                "←",
                move_status_title(task, -1),
                move_status(task, -1),
                cx,
            ))
            .child(move_button(
                "up",
                "↑",
                "Raise priority".into(),
                step(column, &id, -1),
                cx,
            ))
            .child(move_button(
                "down",
                "↓",
                "Lower priority".into(),
                step(column, &id, 1),
                cx,
            ))
            .child(move_button(
                "right",
                "→",
                move_status_title(task, 1),
                move_status(task, 1),
                cx,
            ));

        let line = |top: bool| {
            div()
                .absolute()
                .left(px(4.))
                .right(px(4.))
                .h(px(2.))
                .rounded(px(2.))
                .bg(color(base.accent))
                .when(top, |el| el.top(px(-6.)))
                .when(!top, |el| el.bottom(px(-6.)))
        };

        let owner_id = id.clone();
        let owner_chip: AnyElement = match &task.assignee {
            Some(assignee) => div()
                .id(SharedString::from(format!("board-assignee-{id}")))
                .flex()
                .items_center()
                .gap(px(4.))
                .min_w_0()
                .max_w(px(100.))
                .text_size(px(10.5))
                .text_color(color(base.dim))
                .cursor_pointer()
                .tooltip(tip(assignee_title(assignee)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_owner(owner_id.clone(), cx)
                }))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(color(base.accent_dim))
                        .text_color(color(base.text))
                        .text_size(px(7.5))
                        .font_weight(FontWeight::BOLD)
                        .child(assignee_initials(&assignee.name)),
                )
                .child(div().min_w_0().truncate().child(assignee.name.clone()))
                .into_any_element(),
            None => div()
                .id(SharedString::from(format!("board-assign-{id}")))
                .text_size(px(10.))
                .text_color(color(base.faint))
                .cursor_pointer()
                .when(owner_open.is_none(), |el| {
                    el.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.))
                })
                .hover(|s| s.text_color(color(base.text)))
                .tooltip(tip("Assign an owner"))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_owner(owner_id.clone(), cx)
                }))
                .child("+ Owner")
                .into_any_element(),
        };

        let ignore_id = id.clone();
        let meta =
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .text_size(text::small())
                .when(task.kind == "design", |el| el.child(Tag::new("Design")))
                .child(Tag::new(task.source_label()))
                .when(can_ignore, |el| {
                    el.child(
                    div()
                        .id(SharedString::from(format!("board-ignore-{id}")))
                        .px(px(5.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(color(base.line_soft))
                        .text_size(px(10.))
                        .text_color(color(base.faint))
                        .cursor_pointer()
                        .hover(|s| s.text_color(color(base.text)).border_color(color(base.line)))
                        .tooltip(tip(if task.ignored {
                            "Bring this external ticket back to the default board"
                        } else {
                            "Hide this external ticket by default without cancelling or changing it"
                        }))
                        .on_click(cx.listener({
                            let ignored = task.ignored;
                            move |this, _: &ClickEvent, _, cx| {
                                this.toggle_ignored(ignore_id.clone(), !ignored, cx)
                            }
                        }))
                        .child(if task.ignored { "Restore" } else { "Ignore" }),
                )
                })
                .child(owner_chip)
                .when(task.sync.as_ref().is_some_and(|s| s.pending), |el| {
                    el.child(
                        div()
                            .text_size(px(9.5))
                            .text_color(color(base.amber))
                            .child("↻ sync"),
                    )
                })
                .child(
                    div()
                        .text_color(color(base.faint))
                        .child(task.progress_label()),
                );

        let chips = task.workstreams.iter().take(3).map(|ws| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .rounded(px(10.))
                .bg(color(base.panel_3))
                .text_size(text::badge())
                .text_color(color(base.dim))
                .child(StatusDot::new(dot(workstream_tone(&ws.status))))
                .child(ws.status.replace('_', " "))
        });
        let more = task.workstreams.len().saturating_sub(3);

        let drag = CardDrag {
            id: id.clone(),
            title: task.title.clone(),
            column: autopilot_shared::design::BOARD_COLUMNS
                .iter()
                .find(|c| c.status == status)
                .map(|c| c.label)
                .unwrap_or(""),
        };
        let screen_entity = cx.entity().downgrade();
        let (move_id, drop_id, can_drop_id) = (id.clone(), id.clone(), id.clone());

        div()
            .id(SharedString::from(format!("board-card-{id}")))
            .group(group)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(7.))
            .px(px(10.))
            .pt(px(9.))
            .pb(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line))
            .when(blocked.is_some() || ignored, |el| el.border_dashed())
            .bg(color(base.panel_2))
            .cursor_grab()
            .hover(|s| s.border_color(color(0x343943)))
            .when(blocked.is_some(), |el| el.opacity(0.5))
            .when(ignored && blocked.is_none(), |el| el.opacity(0.68))
            .when(dragging, |el| el.opacity(0.4))
            .on_drag(drag, move |drag, _, _, cx| {
                let id = drag.id.clone();
                let _ = screen_entity.update(cx, |this, cx| {
                    this.board.dragging = Some(id);
                    this.board.drop_target = None;
                    cx.notify();
                });
                cx.new(|_| drag.clone())
            })
            .on_drag_move::<CardDrag>(cx.listener(
                move |this, event: &DragMoveEvent<CardDrag>, _, cx| {
                    if !event.bounds.contains(&event.event.position) {
                        return;
                    }
                    if event.drag(cx).id == move_id {
                        return;
                    }
                    let position = DropPosition::of(
                        f32::from(event.event.position.y),
                        f32::from(event.bounds.origin.y),
                        f32::from(event.bounds.size.height),
                    );
                    this.hover_card(&move_id, status, position, cx);
                },
            ))
            .can_drop(move |value, _, _| {
                value
                    .downcast_ref::<CardDrag>()
                    .is_some_and(|drag| drag.id != can_drop_id)
            })
            .on_drop(cx.listener(move |this, drag: &CardDrag, _, cx| {
                this.drop_on_card(&drag.id.clone(), &drop_id, cx);
            }))
            .when(insertion == Some(DropPosition::Before), |el| {
                el.child(line(true))
            })
            .when(insertion == Some(DropPosition::After), |el| {
                el.child(line(false))
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child(task.title.clone()),
                    )
                    .child(controls),
            )
            .when_some(blocked, |el, (label, detail)| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_dashed()
                        .border_color(color(base.amber))
                        .text_size(px(10.))
                        .text_color(color(base.amber))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(div().text_color(color(base.dim)).child(detail)),
                )
            })
            .when(ignored, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_dashed()
                        .border_color(color(base.line))
                        .text_size(px(10.))
                        .text_color(color(base.dim))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(base.text))
                                .child("Ignored"),
                        )
                        .child(tracker_label(task)),
                )
            })
            .child(meta)
            .when_some(owner_open, |el, form| {
                el.child(self.render_owner(task, form, cx))
            })
            .when(task.progress.total > 0, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .children(chips)
                        .when(more > 0, |el| el.child(hint(format!("+{more}")))),
                )
            })
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(
                        if task.progress.needs_action > 0 && task.stats.files_changed == 0 {
                            base.amber
                        } else {
                            base.faint
                        },
                    ))
                    .child(task.stats_label()),
            )
            .into_any_element()
    }

    /// The task page's owner editor (`TaskAssigneeEditor`), inline on the card.
    fn render_owner(&self, task: &ProjectTask, form: bool, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let busy = self.board.owner_busy;
        let viewer = self.board.filters.viewer.clone();
        let current: AnyElement = match &task.assignee {
            Some(assignee) => div()
                .text_color(color(base.text))
                .child(match &assignee.email {
                    Some(email) => format!("{} · {email}", assignee.name),
                    None => assignee.name.clone(),
                })
                .into_any_element(),
            None => div()
                .text_color(color(base.faint))
                .child("Unassigned")
                .into_any_element(),
        };
        let me = viewer.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.bg))
            .text_size(text::small())
            .child(current)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("board-owner-me-tip")
                            .tooltip(tip(match &viewer {
                                Some(viewer) => format!("Assign this ticket to {}", viewer.name),
                                None => "Set who you are on the planning board first".to_owned(),
                            }))
                            .child(
                                Button::new("board-owner-me", "Assign to me")
                                    .disabled(viewer.is_none() || busy)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(me) = &me {
                                            this.assign(Some(me.assignee()), cx);
                                        }
                                    })),
                            ),
                    )
                    .when(task.assignee.is_some(), |el| {
                        el.child(
                            Button::new("board-owner-unassign", "Unassign")
                                .disabled(busy)
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.assign(None, cx)
                                    }),
                                ),
                        )
                    })
                    .child(
                        Button::new(
                            "board-owner-change",
                            if form { "Cancel" } else { "Change owner" },
                        )
                        .disabled(busy)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                if let Some((_, form)) = this.board.owner.as_mut() {
                                    *form = !*form;
                                }
                                cx.notify();
                            },
                        )),
                    ),
            )
            .when(viewer.is_none(), |el| {
                el.child(hint(
                    "Set who you are in the board's view bar to use Assign to me.",
                ))
            })
            .when(form, |el| {
                el.child(field("Owner name", &self.board.owner_name))
                    .child(field("Owner email", &self.board.owner_email))
                    .child(field("Tracker user id", &self.board.owner_id))
                    .child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .child(
                                Button::new("board-owner-save", "Save owner")
                                    .primary()
                                    .pending(busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.save_owner(cx)
                                    })),
                            )
                            .child(
                                Button::new("board-owner-clear", "Clear owner")
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        for input in [
                                            this.board.owner_name.clone(),
                                            this.board.owner_email.clone(),
                                            this.board.owner_id.clone(),
                                        ] {
                                            input.update(cx, |input, cx| input.clear(cx));
                                        }
                                        this.assign(None, cx)
                                    })),
                            ),
                    )
            })
            .when_some(self.board.owner_error.clone(), |el, error| {
                el.child(div().text_color(color(base.red)).child(error))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Overflow, Styled};

    #[test]
    fn board_scroll_containers_stay_on_their_own_axis() {
        let mut board = board_columns(Vec::new());
        let style = board.style();
        assert_eq!(style.overflow.x, Some(Overflow::Scroll));
        assert_eq!(
            style.restrict_scroll_to_axis,
            Some(true),
            "a vertical wheel delta must not slide the horizontal board"
        );

        let mut column = scroll_on_own_axis(div().id("column").overflow_y_scroll());
        let style = column.style();
        assert_eq!(style.overflow.y, Some(Overflow::Scroll));
        assert_eq!(
            style.restrict_scroll_to_axis,
            Some(true),
            "a sideways swipe must not scroll a column vertically"
        );
    }
}
