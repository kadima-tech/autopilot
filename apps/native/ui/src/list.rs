//! A virtualised, selectable list of equal-height rows.
//!
//! [`SelectableList`] draws the selection the same way everywhere: a
//! `--panel-3` row with a 2px accent stripe, `--panel-2` on hover, hairline
//! dividers. Keyboard movement is the [`SelectNext`] / [`SelectPrevious`]
//! actions (↓/j and ↑/k), resolved with [`step`]. Give the list a focus
//! handle and it handles them itself; or bind [`bindings`] to the host's own
//! key context and call [`step`] from the host, as a screen whose root holds
//! focus does.

use crate::events::SelectHandler;
use crate::theme::{color, theme};
use gpui::{
    actions, div, prelude::*, px, uniform_list, AnyElement, App, ClickEvent, ElementId,
    FocusHandle, KeyBinding, Pixels, ScrollStrategy, UniformListScrollHandle, Window,
};
use std::ops::Range;
use std::rc::Rc;

actions!(list, [SelectNext, SelectPrevious]);

/// The key context a focused [`SelectableList`] sets.
pub const CONTEXT: &str = "List";

/// ↓/j and ↑/k in `context`.
pub fn bindings(context: &str) -> Vec<KeyBinding> {
    let cx = Some(context);
    vec![
        KeyBinding::new("down", SelectNext, cx),
        KeyBinding::new("j", SelectNext, cx),
        KeyBinding::new("up", SelectPrevious, cx),
        KeyBinding::new("k", SelectPrevious, cx),
    ]
}

/// The row `delta` steps from `current` in a list of `len`, clamped to the
/// ends. With nothing selected, any step selects the first row.
pub fn step(current: Option<usize>, delta: isize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match current {
        Some(ix) => (ix.min(len - 1) as isize + delta).clamp(0, len as isize - 1) as usize,
        None => 0,
    })
}

type RenderRow = Rc<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

#[derive(IntoElement)]
pub struct SelectableList {
    id: ElementId,
    count: usize,
    row_height: Pixels,
    selected: Option<usize>,
    scroll: Option<UniformListScrollHandle>,
    focus: Option<FocusHandle>,
    render_row: RenderRow,
    on_select: Option<SelectHandler>,
}

impl SelectableList {
    /// `render_row(ix, …)` draws row `ix`'s content; the list adds the row
    /// chrome. Use `cx.processor(|this, ix: usize, window, cx| …)` to render
    /// from a view.
    pub fn new(
        id: impl Into<ElementId>,
        count: usize,
        render_row: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            count,
            row_height: px(32.),
            selected: None,
            scroll: None,
            focus: None,
            render_row: Rc::new(render_row),
            on_select: None,
        }
    }

    pub fn row_height(mut self, height: Pixels) -> Self {
        self.row_height = height;
        self
    }

    pub fn selected(mut self, ix: Option<usize>) -> Self {
        self.selected = ix;
        self
    }

    /// Keep the scroll position across renders and let keyboard moves bring
    /// the selection into view.
    pub fn track_scroll(mut self, handle: UniformListScrollHandle) -> Self {
        self.scroll = Some(handle);
        self
    }

    /// Handle ↓/j and ↑/k while this handle (or a child) is focused.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }

    /// Called with the row the user clicked or moved to.
    pub fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for SelectableList {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let (selected, height, render_row) = (self.selected, self.row_height, self.render_row);
        let on_click = self.on_select.clone();
        let rows = move |range: Range<usize>, window: &mut Window, cx: &mut App| {
            range
                .map(|ix| {
                    let active = selected == Some(ix);
                    let on_click = on_click.clone();
                    div()
                        .id(ix)
                        .w_full()
                        .h(height)
                        .flex()
                        .border_b_1()
                        .border_color(color(base.line_soft))
                        .when(active, |row| row.bg(color(base.panel_3)))
                        .when(!active, |row| {
                            row.hover(move |row| row.bg(color(base.panel_2)))
                                .active(move |row| row.bg(color(base.panel_3)))
                        })
                        .cursor_pointer()
                        .when_some(on_click, |row, handler| {
                            row.on_click(move |_: &ClickEvent, window, cx| handler(&ix, window, cx))
                        })
                        .child(
                            div()
                                .w(px(2.))
                                .h_full()
                                .when(active, |stripe| stripe.bg(color(base.accent))),
                        )
                        .child(render_row(ix, window, cx))
                })
                .collect::<Vec<_>>()
        };
        let list = uniform_list(self.id.clone(), self.count, rows)
            .when_some(self.scroll.clone(), |list, handle| {
                list.track_scroll(handle)
            })
            .flex_1();

        let count = self.count;
        let scroll = self.scroll;
        let mover = move |delta: isize, handler: SelectHandler| {
            let scroll = scroll.clone();
            move |window: &mut Window, cx: &mut App| {
                if let Some(ix) = step(selected, delta, count) {
                    if let Some(scroll) = scroll.as_ref() {
                        scroll.scroll_to_item(ix, ScrollStrategy::Top);
                    }
                    handler(&ix, window, cx);
                }
            }
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(list)
            .when_some(self.focus.zip(self.on_select), |el, (focus, handler)| {
                let next = mover(1, handler.clone());
                let previous = mover(-1, handler);
                el.key_context(CONTEXT)
                    .track_focus(&focus)
                    .on_action(move |_: &SelectNext, window, cx| next(window, cx))
                    .on_action(move |_: &SelectPrevious, window, cx| previous(window, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::step;

    #[test]
    fn steps_clamp_to_the_ends() {
        assert_eq!(step(Some(0), -1, 3), Some(0));
        assert_eq!(step(Some(1), 1, 3), Some(2));
        assert_eq!(step(Some(2), 1, 3), Some(2));
    }

    #[test]
    fn a_first_step_selects_the_first_row() {
        assert_eq!(step(None, 1, 3), Some(0));
        assert_eq!(step(None, -1, 3), Some(0));
    }

    #[test]
    fn an_empty_list_selects_nothing() {
        assert_eq!(step(None, 1, 0), None);
        assert_eq!(step(Some(4), 1, 0), None);
    }

    #[test]
    fn a_selection_past_a_shrunk_list_is_pulled_back() {
        assert_eq!(step(Some(9), 1, 3), Some(2));
        assert_eq!(step(Some(9), -1, 3), Some(1));
    }
}
