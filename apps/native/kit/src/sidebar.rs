//! The sidebar: the status groups (`sidebar_groups`), each a Collapsible.
//! Rows are plain data so the component holds no borrow of the screen's
//! state.

use crate::marks::state_glyph;
use autopilot_shared::present::palette::{NEW_TASK, SEARCH_PLACEHOLDER};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_shared::present::{GroupKey, StateMark};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::badge::Tag;
use autopilot_ui::{
    tooltip, Button, Collapsible, CountTone, DotTone, EmptyNote, Panel, Resizable, SearchField,
    SelectableList, StatusDot,
};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};
use std::rc::Rc;

pub const ROW_HEIGHT: f32 = 46.;

#[derive(Debug, Clone, Default)]
pub struct Row {
    pub title: SharedString,
    pub sub: SharedString,
    pub dot: Option<DotTone>,
    /// A state drawn as its glyph before the title, in place of the dot;
    /// its label is in [`Row::detail`].
    pub state: Option<StateMark>,
    /// What the row leaves out, on hover: the state and the full status.
    pub detail: Option<SharedString>,
    /// What kind of item it is, as a quiet tag before [`Row::sub`] (a
    /// workstream's workflow step); `None` for the usual kind.
    pub tag: Option<SharedString>,
}

pub struct Group {
    pub key: GroupKey,
    pub open: bool,
    pub rows: Rc<Vec<Row>>,
    /// The highlighted row in this group, if the selection is here.
    pub selected: Option<usize>,
    /// Index of this group's first row among all navigable rows.
    pub offset: usize,
    pub loading: bool,
}

type OnToggle = Rc<dyn Fn(&str, bool, &mut Window, &mut App)>;
type OnSelect = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type OnPress = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Sidebar {
    pub groups: Vec<Group>,
    pub on_toggle: OnToggle,
    /// Called with the row's index among all navigable rows.
    pub on_select: OnSelect,
    /// The search box opens the command palette, as on the web.
    pub on_search: OnPress,
    pub on_new_task: OnPress,
}

/// The search box and the primary create button above a sidebar's groups
/// (`.search`, `.sidebar-new-task`).
pub fn tools(search: SearchField, create: Button) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .pt(px(12.))
        .child(search)
        .child(
            div()
                .mx(px(12.))
                .mb(px(10.))
                .child(create.primary().full_width()),
        )
        .into_any_element()
}

/// One collapsible section of selectable rows, the shape every screen's
/// list takes (status groups, conversations, design reviews).
pub struct RowGroup {
    pub key: SharedString,
    pub label: SharedString,
    pub rows: Rc<Vec<Row>>,
    pub open: bool,
    pub first: bool,
    pub attention: bool,
    pub selected: Option<usize>,
    pub empty: SharedString,
}

impl RowGroup {
    pub fn render(
        self,
        on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let count = self.rows.len();
        let mut head = Collapsible::new(
            SharedString::from(format!("group-{}", self.key)),
            self.label,
        )
        .open(self.open)
        .on_toggle(move |open, window, cx| on_toggle(*open, window, cx));
        if self.first {
            head = head.first();
        }
        if count > 0 {
            head = head.count(count).count_tone(if self.attention {
                CountTone::Attention
            } else {
                CountTone::Neutral
            });
        }
        let selected = self.selected;
        let body: AnyElement = if count == 0 {
            EmptyNote::new(self.empty).compact().into_any_element()
        } else {
            let rows = self.rows.clone();
            div()
                .h(px(ROW_HEIGHT * count as f32))
                .flex()
                .flex_col()
                .child(
                    SelectableList::new(
                        SharedString::from(format!("rows-{}", self.key)),
                        count,
                        move |ix, _, _| render_row(ix, &rows[ix], selected == Some(ix)),
                    )
                    .row_height(px(ROW_HEIGHT))
                    .selected(self.selected)
                    .on_select(move |ix, window, cx| on_select(*ix, window, cx)),
                )
                .into_any_element()
        };
        head.child(body).into_any_element()
    }
}

impl Sidebar {
    fn group(group: Group, first: bool, on_toggle: &OnToggle, on_select: &OnSelect) -> AnyElement {
        let key = group.key;
        let (offset, toggle, select) = (group.offset, on_toggle.clone(), on_select.clone());
        RowGroup {
            key: key.key().into(),
            label: key.label().into(),
            rows: group.rows,
            open: group.open,
            first,
            attention: key.is_attention(),
            selected: group.selected,
            empty: if group.loading {
                "Loading…"
            } else {
                key.empty_note()
            }
            .into(),
        }
        .render(
            move |open, window, cx| toggle(key.key(), open, window, cx),
            move |ix, window, cx| select(offset + ix, window, cx),
        )
    }
}

fn render_row(ix: usize, row: &Row, selected: bool) -> AnyElement {
    let base = theme().base;
    let lead: AnyElement = match &row.state {
        Some(state) => div()
            .flex_none()
            .w(px(14.))
            .flex()
            .justify_center()
            .child(state_glyph(state).text_size(text::body()))
            .into_any_element(),
        None => div()
            .flex_none()
            .w(px(8.))
            .children(row.dot.map(StatusDot::new))
            .into_any_element(),
    };
    div()
        .id(("sidebar-row", ix))
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(12.))
        .when_some(row.detail.clone(), |el, detail| el.tooltip(tooltip(detail)))
        .child(lead)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(text::body())
                        .child(row.title.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .children(row.tag.clone().map(Tag::new))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(text::small())
                                .text_color(color(if selected { base.dim } else { base.faint }))
                                .child(row.sub.clone()),
                        ),
                ),
        )
        .into_any_element()
}

impl RenderOnce for Sidebar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let Sidebar {
            groups,
            on_toggle,
            on_select,
            on_search,
            on_new_task,
        } = self;
        let panel = Panel::new()
            .size_full()
            .border_r_1()
            .child(tools(
                SearchField::new("sidebar-search")
                    .placeholder(SEARCH_PLACEHOLDER)
                    .keycap("⌘K")
                    .on_click(move |_, window, cx| on_search(window, cx)),
                Button::new("sidebar-new-task", format!("+ {NEW_TASK}"))
                    .on_click(move |_, window, cx| on_new_task(window, cx)),
            ))
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(
                        groups
                            .into_iter()
                            .enumerate()
                            .map(|(ix, group)| Self::group(group, ix == 0, &on_toggle, &on_select)),
                    ),
            );
        Resizable::new(panels::ENGINEERING_SIDEBAR, Edge::Right, panel)
    }
}
