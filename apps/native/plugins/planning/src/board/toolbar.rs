//! The board's head and view bar: search, the blocked and ignored reveals,
//! the scopes, "who you are" and the empty-board note.

use super::{field, icon_button, read, set_text};
use autopilot_kit::cards::{hint, title};
use crate::PlanningScreen;
use autopilot_kit::screen::section_head;
use autopilot_shared::planning::board::{
    BoardFilters, BoardScope, BoardView, BoardViewer, TouchedWindow,
};
use autopilot_ui::theme::{color, text, theme, translucent};
use autopilot_ui::{tooltip, Button, ChoiceBuilder, Chip, Segmented};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString};

impl PlanningScreen {
    pub(super) fn open_identity(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn save_identity(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn clear_identity(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn render_board_head(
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
                Chip::new("Select tickets")
                    .active(self.board.selecting)
                    .on_click(
                        "board-select-tickets",
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_selecting(!this.board.selecting, cx)
                        }),
                    ),
            )
            .child(
                Button::new("board-new-task", "+ New task")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_new_task("backlog", window, cx)
                    })),
            )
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
            .into_any_element()
    }

    pub(super) fn render_scope_bar(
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
                .tooltip(tooltip(scope.title()))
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
            .child(self.render_touched(view, filters, cx))
            .child(
                div()
                    .id("board-identity-tip")
                    .tooltip(tooltip(identity_tip))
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

    /// "Recently touched": the toggle, then the window it looks back over.
    /// Picking a window turns the filter on; the toggle clears it.
    fn render_touched(
        &self,
        view: &BoardView,
        filters: &BoardFilters,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = filters.recently_touched;
        let windows = Segmented::new("board-touched-window")
            .items(TouchedWindow::ALL.iter().map(|window| window.label()))
            .when(on, |el| el.selected(filters.touched_window.index()))
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                let window = TouchedWindow::ALL[*ix % TouchedWindow::ALL.len()];
                this.set_filters(
                    |f| {
                        f.recently_touched = true;
                        f.touched_window = window;
                    },
                    cx,
                )
            }));
        div()
            .id("board-touched-tip")
            .tooltip(tooltip(view.touched_note()))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                Chip::new("Recently touched")
                    .small()
                    .active(on)
                    .when(on, |chip| chip.count(view.shown))
                    .on_click(
                        "board-touched",
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_filters(|f| f.recently_touched = !f.recently_touched, cx)
                        }),
                    ),
            )
            .child(windows)
            .into_any_element()
    }

    pub(super) fn render_identity(&self, cx: &mut Context<Self>) -> AnyElement {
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

    pub(super) fn render_empty(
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
            .when(filters.recently_touched, |el| {
                el.child(
                    Button::new("board-empty-touched", "Clear recently touched").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_filters(|f| f.recently_touched = false, cx)
                        }),
                    ),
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
}
