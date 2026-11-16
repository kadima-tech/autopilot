//! Pick one of a few options: [`Tabs`] (an underlined strip that switches
//! the pane below it) and [`Segmented`] (a compact switch, like the top
//! bar's view picker). Both take the same builder calls through
//! [`ChoiceBuilder`].

use crate::badge::{Count, CountTone};
use crate::events::SelectHandler;
use crate::theme::{color, text, theme};
use gpui::{
    div, prelude::*, px, App, ClickEvent, Div, ElementId, FocusHandle, ScrollHandle, SharedString,
    Stateful, Window,
};
use std::collections::BTreeMap;
use std::rc::Rc;

/// The state every one-of-many control shares.
pub struct Choices {
    id: ElementId,
    labels: Vec<SharedString>,
    selected: Option<usize>,
    counts: BTreeMap<usize, usize>,
    focus: Vec<FocusHandle>,
    on_select: Option<SelectHandler>,
    /// Up and Down step through the items instead of Left and Right.
    vertical: bool,
}

impl Choices {
    fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            labels: Vec::new(),
            selected: None,
            counts: BTreeMap::new(),
            focus: Vec::new(),
            on_select: None,
            vertical: false,
        }
    }

    /// One clickable item per label, with `style(item, active)` applied.
    fn items(
        self,
        style: impl Fn(Stateful<Div>, bool) -> Stateful<Div>,
    ) -> impl Iterator<Item = Stateful<Div>> {
        let Choices {
            id,
            labels,
            selected,
            counts,
            focus,
            on_select,
            vertical,
        } = self;
        let count = labels.len();
        labels.into_iter().enumerate().map(move |(ix, label)| {
            let active = selected == Some(ix);
            let item = div()
                .id(ElementId::NamedChild(
                    Box::new(id.clone()),
                    ix.to_string().into(),
                ))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(label)
                .when_some(counts.get(&ix).copied().filter(|n| *n > 0), |el, n| {
                    el.child(Count::new(n).tone(CountTone::Attention))
                });
            let key_handler = on_select.clone();
            let handles = focus.clone();
            let item = style(item, active).when_some(focus.get(ix), |el, handle| {
                el.track_focus(handle)
                    .tab_index(ix as isize)
                    .tab_stop(active)
                    .focus(|style| style.border_color(color(theme().base.accent)))
                    .on_key_down(move |event, window, cx| {
                        let key = match event.keystroke.key.as_str() {
                            "up" if vertical => "left",
                            "down" if vertical => "right",
                            "left" | "right" if vertical => "",
                            key => key,
                        };
                        if let Some(next) = autopilot_shared::present::tab_key_index(ix, count, key)
                        {
                            if let (Some(handler), Some(handle)) = (&key_handler, handles.get(next))
                            {
                                window.focus(handle);
                                handler(&next, window, cx);
                                cx.stop_propagation();
                            }
                        }
                    })
            });
            match on_select.clone() {
                Some(handler) if !active => {
                    item.on_click(move |_: &ClickEvent, window, cx| handler(&ix, window, cx))
                }
                _ => item,
            }
        })
    }
}

/// Builder calls shared by [`Tabs`] and [`Segmented`].
pub trait ChoiceBuilder: Sized {
    fn choices(&mut self) -> &mut Choices;

    fn item(mut self, label: impl Into<SharedString>) -> Self {
        self.choices().labels.push(label.into());
        self
    }

    fn items<L: Into<SharedString>>(mut self, labels: impl IntoIterator<Item = L>) -> Self {
        self.choices()
            .labels
            .extend(labels.into_iter().map(Into::into));
        self
    }

    /// An attention count after item `ix` (the web's pending-decisions
    /// badge); zero shows nothing.
    fn count(mut self, ix: usize, count: usize) -> Self {
        self.choices().counts.insert(ix, count);
        self
    }

    fn selected(mut self, ix: usize) -> Self {
        self.choices().selected = Some(ix);
        self
    }

    /// Persistent focus handles for a keyboard-accessible tab strip.
    fn keyboard_focus(mut self, handles: Vec<FocusHandle>) -> Self {
        self.choices().focus = handles;
        self
    }

    /// Called with the index of an item the user picked (not the active one).
    fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.choices().on_select = Some(Rc::new(handler));
        self
    }
}

/// `.tabs-strip`: an accent underline marks the active tab. A
/// [`Tabs::vertical`] strip is a side list, its active item marked on the
/// left, with optional headings between items.
#[derive(IntoElement)]
pub struct Tabs {
    choices: Choices,
    /// Present when the strip scrolls horizontally; the selected tab is kept
    /// in view.
    scroll: Option<ScrollHandle>,
    /// A vertical strip's headings, each shown above the item it names.
    headings: BTreeMap<usize, SharedString>,
}

impl Tabs {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            choices: Choices::new(id),
            scroll: None,
            headings: BTreeMap::new(),
        }
    }

    /// A side list: one item per row, Up and Down move between them.
    pub fn vertical(mut self) -> Self {
        self.choices.vertical = true;
        self
    }

    /// A heading above item `ix` of a vertical strip.
    pub fn heading(mut self, ix: usize, label: impl Into<SharedString>) -> Self {
        self.headings.insert(ix, label.into());
        self
    }

    /// Make a narrow strip scroll sideways and keep the selected tab visible,
    /// so a long label or a narrow window cannot hide it. The caller owns the
    /// handle so the offset survives renders.
    pub fn scrollable(mut self, handle: ScrollHandle) -> Self {
        self.scroll = Some(handle);
        self
    }
}

impl ChoiceBuilder for Tabs {
    fn choices(&mut self) -> &mut Choices {
        &mut self.choices
    }
}

impl RenderOnce for Tabs {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let Tabs {
            choices,
            scroll,
            mut headings,
        } = self;
        let root = choices.id.clone();
        if choices.vertical {
            return div()
                .id(root)
                .flex()
                .flex_col()
                .gap(px(1.))
                .children(
                    choices
                        .items(move |item, active| {
                            item.px(px(10.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .border_l_2()
                                .text_size(text::control())
                                .when(active, |el| {
                                    el.border_color(color(base.accent))
                                        .bg(color(base.panel_2))
                                        .text_color(color(base.text))
                                })
                                .when(!active, |el| {
                                    el.border_color(color(base.bg))
                                        .text_color(color(base.dim))
                                        .hover(move |el| el.text_color(color(base.text)))
                                })
                        })
                        .enumerate()
                        .flat_map(move |(ix, item)| {
                            let heading = headings.remove(&ix).map(|label| {
                                div()
                                    .pt(px(if ix == 0 { 0. } else { 10. }))
                                    .pb(px(3.))
                                    .px(px(10.))
                                    .text_size(px(10.))
                                    .text_color(color(base.faint))
                                    .child(label.to_uppercase())
                                    .into_any_element()
                            });
                            heading
                                .into_iter()
                                .chain(std::iter::once(item.into_any_element()))
                        }),
                )
                .into_any_element();
        }
        let scrollable = scroll.is_some();
        if let (Some(scroll), Some(selected)) = (scroll.as_ref(), choices.selected) {
            scroll.scroll_to_item(selected);
        }
        div()
            .id(root)
            .flex()
            .gap(px(4.))
            .when_some(scroll, |el, scroll| {
                el.min_w_0().overflow_x_scroll().track_scroll(&scroll)
            })
            .children(choices.items(move |item, active| {
                let item = item
                    .px(px(10.))
                    .py(px(7.))
                    .text_size(text::control())
                    .when(scrollable, |el| el.flex_none().whitespace_nowrap());
                item.border_b_2()
                    .when(active, |el| {
                        el.border_color(color(base.accent))
                            .text_color(color(base.text))
                    })
                    .when(!active, |el| {
                        el.border_color(color(base.bg))
                            .text_color(color(base.dim))
                            .hover(move |el| el.text_color(color(base.text)))
                    })
            }))
            .into_any_element()
    }
}

/// `.segmented`: the active segment is `--panel-3` inside a `--panel-2` track.
#[derive(IntoElement)]
pub struct Segmented(Choices);

impl Segmented {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self(Choices::new(id))
    }
}

impl ChoiceBuilder for Segmented {
    fn choices(&mut self) -> &mut Choices {
        &mut self.0
    }
}

impl RenderOnce for Segmented {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        div()
            .flex()
            .flex_none()
            .p(px(2.))
            .rounded(theme.radius())
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel_2))
            .children(self.0.items(move |item, active| {
                item.px(px(10.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .text_size(text::mono())
                    .when(active, |el| {
                        el.bg(color(base.panel_3)).text_color(color(base.text))
                    })
                    .when(!active, |el| {
                        el.text_color(color(base.dim))
                            .hover(move |el| el.text_color(color(base.text)))
                            .active(move |el| el.bg(color(base.panel_3)))
                    })
            }))
    }
}
