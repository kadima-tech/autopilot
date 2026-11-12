//! The sidebar: status groups (`sidebar_groups`), then the Runtimes and
//! Harnesses sections, each a Collapsible. Rows are plain data so the
//! component holds no borrow of the screen's state.

use super::nav::{HARNESSES, RUNTIMES};
use autopilot_shared::api::Runtime;
use autopilot_shared::present::palette::{NEW_TASK, SEARCH_PLACEHOLDER};
use autopilot_shared::present::{runtime_detail, GroupKey, HarnessRow};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    mono, Button, Collapsible, Count, CountTone, DotTone, EmptyNote, Panel, SearchField,
    SelectableList, StatusDot, Tag,
};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};
use std::rc::Rc;

pub const ROW_HEIGHT: f32 = 46.;

#[derive(Debug, Clone)]
pub struct Row {
    pub title: SharedString,
    pub sub: SharedString,
    pub dot: Option<DotTone>,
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
    pub runtimes: Vec<Runtime>,
    pub runtimes_open: bool,
    pub harnesses: Vec<HarnessRow>,
    pub harness_instances: usize,
    pub harness_sign_in: usize,
    pub harnesses_open: bool,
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
                        move |ix, _, _| render_row(&rows[ix]),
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

    fn runtimes(runtimes: &[Runtime], open: bool, on_toggle: &OnToggle) -> AnyElement {
        let toggle = on_toggle.clone();
        let online = runtimes.iter().filter(|r| r.is_online()).count();
        Collapsible::new("group-runtimes", "Runtimes")
            .open(open)
            .count(online)
            .on_toggle(move |open, window, cx| toggle(RUNTIMES, *open, window, cx))
            .child(if runtimes.is_empty() {
                EmptyNote::new("No runtimes connected.")
                    .compact()
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(runtimes.iter().map(|runtime| {
                        machine_row(
                            if runtime.is_online() {
                                DotTone::Live
                            } else {
                                DotTone::Idle
                            },
                            div().child(if runtime.name.is_empty() {
                                runtime.id.clone()
                            } else {
                                runtime.name.clone()
                            }),
                            runtime_detail(runtime),
                            None,
                        )
                    }))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn harnesses(
        rows: &[HarnessRow],
        instances: usize,
        sign_in: usize,
        open: bool,
        on_toggle: &OnToggle,
    ) -> AnyElement {
        let toggle = on_toggle.clone();
        let base = theme().base;
        let mut section = Collapsible::new("group-harnesses", "Harnesses")
            .open(open)
            .on_toggle(move |open, window, cx| toggle(HARNESSES, *open, window, cx));
        if sign_in > 0 {
            section = section
                .count(sign_in)
                .count_tone(CountTone::Attention)
                .trailing(Count::new(instances));
        } else if instances > 0 {
            section = section.count(instances);
        }
        let body = div().flex().flex_col().children(rows.iter().map(|row| {
            let tone = match row.status.as_str() {
                "ready" => DotTone::Live,
                "broken" => DotTone::Warning,
                _ => DotTone::Idle,
            };
            let title = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(row.title.clone())
                .children(row.plan.clone().map(Tag::new))
                .when(row.needs_sign_in, |el| {
                    el.child(
                        div()
                            .text_size(text::badge())
                            .text_color(color(base.amber))
                            .child("sign-in needed"),
                    )
                });
            let models = match row.models {
                Some(1) => Some("1 model".to_owned()),
                Some(n) => Some(format!("{n} models")),
                None => None,
            };
            let meta = [Some(row.meta.clone()).filter(|m| !m.is_empty()), models]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            let head = row.group.clone().map(|(name, count)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .pt(px(6.))
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(name)
                    .child(Count::new(count))
            });
            div().flex().flex_col().children(head).child(machine_row(
                tone,
                title,
                meta,
                row.login_command.clone(),
            ))
        }));
        section
            .child(if rows.is_empty() {
                EmptyNote::new("No harnesses detected.")
                    .compact()
                    .into_any_element()
            } else {
                body.into_any_element()
            })
            .into_any_element()
    }
}

fn render_row(row: &Row) -> AnyElement {
    let base = theme().base;
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(12.))
        .child(
            div()
                .flex_none()
                .w(px(8.))
                .children(row.dot.map(StatusDot::new)),
        )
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
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(row.sub.clone()),
                ),
        )
        .into_any_element()
}

fn machine_row(
    tone: DotTone,
    title: impl IntoElement,
    detail: String,
    command: Option<String>,
) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .items_start()
        .gap(px(9.))
        .px(px(12.))
        .py(px(6.))
        .child(div().flex_none().pt(px(5.)).child(StatusDot::new(tone)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .text_size(text::body())
                .child(title)
                .when(!detail.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(detail),
                    )
                })
                .when_some(command, |el, command| {
                    el.child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(color(base.dim))
                            .child(mono(command)),
                    )
                }),
        )
        .into_any_element()
}

impl RenderOnce for Sidebar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let Sidebar {
            groups,
            runtimes,
            runtimes_open,
            harnesses,
            harness_instances,
            harness_sign_in,
            harnesses_open,
            on_toggle,
            on_select,
            on_search,
            on_new_task,
        } = self;
        Panel::new()
            .w(px(320.))
            .flex_none()
            .h_full()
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
                    )
                    .child(Self::runtimes(&runtimes, runtimes_open, &on_toggle))
                    .child(Self::harnesses(
                        &harnesses,
                        harness_instances,
                        harness_sign_in,
                        harnesses_open,
                        &on_toggle,
                    )),
            )
    }
}
