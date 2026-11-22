//! Selectable message text for the transcript.
//!
//! GPUI 0.2 lays text out but does not select it. A [`SelectableText`] keeps
//! the laid-out block in a shared [`TranscriptSelection`], starts a selection
//! on mouse down, extends it while the pointer drags (including across the
//! message's paragraphs), and paints the selected range with the accent tint.
//! The chat view copies the range with ⌘C. Selection only listens for mouse
//! events on text; wheel scrolling and drag targets elsewhere are untouched.

use gpui::{
    prelude::*, App, Bounds, CursorStyle, DispatchPhase, Element, ElementId, FocusHandle, Hitbox,
    HitboxBehavior, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString,
    StyledText, TextLayout, Window,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use crate::theme::{color, theme};

/// One laid-out text block, in window coordinates.
#[derive(Clone)]
struct Block {
    id: SharedString,
    base: usize,
    bounds: Bounds<Pixels>,
    layout: TextLayout,
}

/// What the transcript has selected. One selection is active at a time, across
/// every block of one message.
struct SelectionState {
    message_id: Option<SharedString>,
    message: Rc<RefCell<String>>,
    anchor: usize,
    head: usize,
    down: usize,
    moving: bool,
    moved: bool,
    active_block: Option<SharedString>,
    blocks: HashMap<SharedString, Vec<Block>>,
    focus: FocusHandle,
}

impl SelectionState {
    fn index_at(&self, point: Point<Pixels>) -> Option<usize> {
        let message = self.message_id.as_ref()?;
        let blocks = self.blocks.get(message)?;
        if blocks.is_empty() {
            return None;
        }
        let block = blocks
            .iter()
            .find(|block| block.bounds.contains(&point))
            .or_else(|| {
                let at = point;
                blocks.iter().min_by(|left, right| {
                    let distance = |bounds: &Bounds<Pixels>| {
                        let center = bounds.center();
                        let dx = f32::from(at.x - center.x);
                        let dy = f32::from(at.y - center.y);
                        dx * dx + dy * dy
                    };
                    distance(&left.bounds)
                        .partial_cmp(&distance(&right.bounds))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            })?;
        let index = block
            .layout
            .index_for_position(point)
            .unwrap_or_else(|index| index);
        Some(block.base.saturating_add(index))
    }

    fn range(&self) -> Option<Range<usize>> {
        (self.anchor != self.head).then_some(self.anchor.min(self.head)..self.anchor.max(self.head))
    }
}

/// The handle every selectable block and the chat view share.
#[derive(Clone)]
pub struct TranscriptSelection(Rc<RefCell<SelectionState>>);

impl TranscriptSelection {
    pub fn new(focus: FocusHandle) -> Self {
        Self(Rc::new(RefCell::new(SelectionState {
            message_id: None,
            message: Rc::new(RefCell::new(String::new())),
            anchor: 0,
            head: 0,
            down: 0,
            moving: false,
            moved: false,
            active_block: None,
            blocks: HashMap::new(),
            focus,
        })))
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.0.borrow().focus.clone()
    }

    /// The selected text, if this range covers any.
    pub fn text(&self) -> Option<String> {
        let state = self.0.borrow();
        let range = state.range()?;
        let message = state.message.borrow();
        selected_slice(&message, range.start, range.end)
    }

    /// Put a selection on `message_id` without a pointer, for a fixture or a
    /// keyboard-driven selection. `message` is the same flat text the renderer
    /// laid out.
    pub fn select(
        &self,
        message_id: &str,
        message: Rc<RefCell<String>>,
        anchor: usize,
        head: usize,
    ) {
        let mut state = self.0.borrow_mut();
        state.message_id = Some(SharedString::from(message_id.to_owned()));
        let len = message.borrow().len();
        state.message = message;
        state.anchor = anchor.min(len);
        state.head = head.min(len);
        state.down = state.anchor;
        state.moving = false;
        state.moved = state.anchor != state.head;
        state.active_block = None;
    }

    /// The selected range inside `message_id`, for a block laying that message out.
    pub fn range_for(&self, message_id: &str) -> Option<Range<usize>> {
        let state = self.0.borrow();
        (state
            .message_id
            .as_ref()
            .is_some_and(|id| id.as_str() == message_id))
        .then(|| state.range())
        .flatten()
    }

    pub fn clear(&self) {
        let mut state = self.0.borrow_mut();
        state.anchor = 0;
        state.head = 0;
        state.moving = false;
        state.moved = false;
        state.active_block = None;
        state.message_id = None;
    }

    fn register(&self, message_id: &str, block: Block) {
        let mut state = self.0.borrow_mut();
        let blocks = state
            .blocks
            .entry(SharedString::from(message_id.to_owned()))
            .or_default();
        match blocks.iter_mut().find(|existing| existing.id == block.id) {
            Some(existing) => *existing = block,
            None => blocks.push(block),
        }
    }

    fn begin(
        &self,
        message_id: &str,
        message: Rc<RefCell<String>>,
        index: usize,
        block: SharedString,
    ) {
        let mut state = self.0.borrow_mut();
        state.message_id = Some(SharedString::from(message_id.to_owned()));
        state.message = message;
        state.anchor = index;
        state.head = index;
        state.down = index;
        state.moving = true;
        state.moved = false;
        state.active_block = Some(block);
    }

    fn extend(&self, point: Point<Pixels>) -> bool {
        let mut state = self.0.borrow_mut();
        let Some(index) = state.index_at(point) else {
            return false;
        };
        state.head = index;
        if state.head != state.anchor {
            state.moved = true;
        }
        true
    }

    /// Stop dragging. Returns whether the pointer moved, so a plain click still
    /// opens a link and a drag selects instead of opening it.
    fn finish(&self) -> bool {
        let mut state = self.0.borrow_mut();
        let moved = state.moved;
        state.moving = false;
        state.active_block = None;
        moved
    }
}

/// What a click on one of a block's link ranges does.
pub type Click = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The cursor over selectable text: the pointing hand over a link range, the
/// I-beam everywhere else in the block. One rule, used by every block.
pub fn text_cursor(over_link: bool) -> CursorStyle {
    if over_link {
        CursorStyle::PointingHand
    } else {
        CursorStyle::IBeam
    }
}

/// The hitbox and the last link-hover state. The state persists across frames
/// so a move inside one block (plain text ↔ link) asks for the repaint that
/// applies the new cursor.
pub struct CursorState {
    hitbox: Hitbox,
    over_link: Rc<Cell<Option<bool>>>,
}

/// Whether `position` is inside the block and over one of its link ranges.
fn link_at(
    layout: &TextLayout,
    ranges: &[Range<usize>],
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
) -> bool {
    bounds.contains(&position)
        && layout
            .index_for_position(position)
            .ok()
            .is_some_and(|index| ranges.iter().any(|range| range.contains(&index)))
}

/// A `StyledText` block that participates in the transcript selection.
pub struct SelectableText {
    element_id: ElementId,
    block_id: SharedString,
    message_id: SharedString,
    message: Rc<RefCell<String>>,
    base: usize,
    text: StyledText,
    selection: TranscriptSelection,
    click_ranges: Vec<Range<usize>>,
    on_click: Option<Click>,
}

impl SelectableText {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        element_id: impl Into<ElementId>,
        block_id: impl Into<SharedString>,
        message_id: impl Into<SharedString>,
        message: Rc<RefCell<String>>,
        base: usize,
        text: StyledText,
        selection: TranscriptSelection,
        click_ranges: Vec<Range<usize>>,
        on_click: Option<Click>,
    ) -> Self {
        Self {
            element_id: element_id.into(),
            block_id: block_id.into(),
            message_id: message_id.into(),
            message,
            base,
            text,
            selection,
            click_ranges,
            on_click,
        }
    }
}

impl Element for SelectableText {
    type RequestLayoutState = TextLayout;
    type PrepaintState = CursorState;

    fn id(&self) -> Option<ElementId> {
        Some(self.element_id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let (layout_id, _) = self.text.request_layout(None, inspector_id, window, cx);
        (layout_id, self.text.layout().clone())
    }

    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut TextLayout,
        window: &mut Window,
        cx: &mut App,
    ) -> CursorState {
        self.text
            .prepaint(None, inspector_id, bounds, &mut (), window, cx);
        self.selection.register(
            &self.message_id,
            Block {
                id: self.block_id.clone(),
                base: self.base,
                bounds,
                layout: self.text.layout().clone(),
            },
        );
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let over_link = window.with_element_state(
            id.expect("selectable text has an element id"),
            |state: Option<Rc<Cell<Option<bool>>>>, _| {
                let cell = state.unwrap_or_default();
                (cell.clone(), cell)
            },
        );
        let link = link_at(
            self.text.layout(),
            &self.click_ranges,
            window.mouse_position(),
            bounds,
        );
        over_link.set(Some(link));
        window.set_cursor_style(text_cursor(link), &hitbox);
        CursorState { hitbox, over_link }
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut TextLayout,
        cursor: &mut CursorState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = window.current_view();
        {
            // A move inside the block changes the cursor without changing the
            // hitbox, so ask for the frame that applies the new style.
            let over_link = cursor.over_link.clone();
            let hitbox = cursor.hitbox.clone();
            let hover_layout = layout.clone();
            let ranges = self.click_ranges.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let link = hitbox.is_hovered(window)
                    && link_at(&hover_layout, &ranges, event.position, bounds);
                if over_link.get() != Some(link) {
                    over_link.set(Some(link));
                    cx.notify(view);
                }
            });
        }
        let dragging = {
            let state = self.selection.0.borrow();
            state.moving
                && state
                    .active_block
                    .as_ref()
                    .is_some_and(|block| block == &self.block_id)
        };
        if dragging {
            let selection = self.selection.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && selection.extend(event.position) {
                    cx.notify(view);
                }
            });

            let selection = self.selection.clone();
            let base = self.base;
            let ranges = self.click_ranges.clone();
            let on_click = self.on_click.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let up = selection.0.borrow().index_at(event.position);
                let (down, moved) = {
                    let state = selection.0.borrow();
                    (state.down, state.moved)
                };
                if !moved {
                    if let Some(up) = up {
                        let down = down.saturating_sub(base);
                        let up = up.saturating_sub(base);
                        if let Some(ix) = ranges
                            .iter()
                            .position(|range| range.contains(&down) && range.contains(&up))
                        {
                            if let Some(on_click) = &on_click {
                                on_click(ix, window, cx);
                            }
                        }
                    }
                }
                selection.finish();
                if !moved {
                    selection.clear();
                }
                cx.notify(view);
            });
        } else {
            // A fresh press starts a selection at the character under the pointer.
            let selection = self.selection.clone();
            let block = self.block_id.clone();
            let message_id = self.message_id.clone();
            let message = self.message.clone();
            let base = self.base;
            let press_hitbox = cursor.hitbox.clone();
            let press_layout = layout.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || !press_hitbox.is_hovered(window)
                    || event.button != gpui::MouseButton::Left
                {
                    return;
                }
                let Ok(index) = press_layout.index_for_position(event.position) else {
                    return;
                };
                selection.begin(
                    &message_id,
                    message.clone(),
                    base.saturating_add(index),
                    block.clone(),
                );
                window.focus(&selection.focus_handle());
                cx.notify(view);
            });
        }

        self.text
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
    }
}

impl IntoElement for SelectableText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// The selected-text tint; a quiet accent wash so the text stays readable.
pub fn selection_highlight() -> gpui::HighlightStyle {
    let mut accent = color(theme().base.accent);
    accent.a = 0.24;
    gpui::HighlightStyle {
        background_color: Some(accent.into()),
        ..Default::default()
    }
}

/// The text between two offsets, whichever order the drag went in.
pub fn selected_slice(text: &str, anchor: usize, head: usize) -> Option<String> {
    let (start, end) = (anchor.min(head), anchor.max(head));
    (start < end && end <= text.len()).then(|| text[start..end].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_an_ibeam_and_links_are_a_pointing_hand() {
        assert_eq!(text_cursor(false), CursorStyle::IBeam);
        assert_eq!(text_cursor(true), CursorStyle::PointingHand);
    }

    #[test]
    fn a_drag_copies_the_slice_in_either_direction() {
        assert_eq!(
            selected_slice("select this text", 7, 11).as_deref(),
            Some("this")
        );
        assert_eq!(
            selected_slice("select this text", 11, 7).as_deref(),
            Some("this")
        );
        assert_eq!(selected_slice("select this text", 4, 4), None);
        assert_eq!(selected_slice("short", 2, 99), None);
    }
}
