//! The multi-line layout of [`super::TextInput`]: hard lines split on `\n`,
//! each soft-wrapped to the field's width, growing from one row up to the
//! field's `max_rows` and scrolling vertically past that.

use super::TextInput;
use crate::theme::{color, theme};
use gpui::{
    fill, point, px, relative, size, App, AvailableSpace, Bounds, ElementId, ElementInputHandler,
    Entity, GlobalElementId, IntoElement, LayoutId, PaintQuad, Pixels, Point, SharedString, Style,
    TextAlign, TextRun, Window, WrappedLine,
};
use std::ops::Range;

/// Byte ranges of the `\n`-separated lines of `text`, a trailing newline
/// giving a last empty line, as `shape_text` lays them out.
pub fn hard_lines(text: &str) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (ix, _) in text.match_indices('\n') {
        lines.push(start..ix);
        start = ix + 1;
    }
    lines.push(start..text.len());
    lines
}

/// The wrapped lines of the last paint, for hit-testing and IME bounds.
#[derive(Clone)]
pub struct AreaLayout {
    lines: Vec<WrappedLine>,
    starts: Vec<usize>,
    tops: Vec<Pixels>,
    line_height: Pixels,
    height: Pixels,
}

impl AreaLayout {
    fn shape(
        text: SharedString,
        runs: &[TextRun],
        font_size: Pixels,
        line_height: Pixels,
        width: Pixels,
        window: &Window,
    ) -> Self {
        let starts: Vec<usize> = hard_lines(&text).into_iter().map(|r| r.start).collect();
        let lines: Vec<WrappedLine> = window
            .text_system()
            .shape_text(text, font_size, runs, Some(width), None)
            .map(|lines| lines.into_vec())
            .unwrap_or_default();
        let mut tops = Vec::with_capacity(lines.len());
        let mut height = px(0.);
        for line in &lines {
            tops.push(height);
            height += line.size(line_height).height;
        }
        let starts = starts.into_iter().take(lines.len()).collect();
        Self {
            lines,
            starts,
            tops,
            line_height,
            height: height.max(line_height),
        }
    }

    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    fn line_of(&self, offset: usize) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(ix) => ix,
            Err(ix) => ix.saturating_sub(1),
        }
    }

    /// Top-left of the glyph at `offset`, relative to the text's origin.
    pub fn position(&self, offset: usize) -> Point<Pixels> {
        if self.lines.is_empty() {
            return point(px(0.), px(0.));
        }
        let ix = self.line_of(offset);
        let local = offset
            .saturating_sub(self.starts[ix])
            .min(self.lines[ix].len());
        let at = self.lines[ix]
            .position_for_index(local, self.line_height)
            .unwrap_or_default();
        point(at.x, at.y + self.tops[ix])
    }

    /// The offset closest to `position` (relative to the text's origin).
    pub fn index_at(&self, position: Point<Pixels>) -> usize {
        let Some(last) = self.lines.len().checked_sub(1) else {
            return 0;
        };
        let y = position.y.max(px(0.));
        let ix = (0..=last)
            .find(|&ix| y < self.tops[ix] + self.lines[ix].size(self.line_height).height)
            .unwrap_or(last);
        let local = point(position.x.max(px(0.)), y - self.tops[ix]);
        let index = match self.lines[ix].closest_index_for_position(local, self.line_height) {
            Ok(index) | Err(index) => index,
        };
        self.starts[ix] + index.min(self.lines[ix].len())
    }
}

pub struct AreaElement {
    pub input: Entity<TextInput>,
}

pub struct AreaPrepaint {
    layout: AreaLayout,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
    scroll_y: Pixels,
}

impl IntoElement for AreaElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui::Element for AreaElement {
    type RequestLayoutState = ();
    type PrepaintState = AreaPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        // The measure callback runs outside this element's text style, so
        // capture it now.
        let text_style = window.text_style();
        let line_height = window.line_height();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let input = self.input.clone();
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, cx| {
                let width = known
                    .width
                    .or(match available.width {
                        AvailableSpace::Definite(width) => Some(width),
                        _ => None,
                    })
                    .unwrap_or(px(480.));
                let input = input.read(cx);
                let (text, runs) = input.display_runs(&text_style);
                let layout = AreaLayout::shape(text, &runs, font_size, line_height, width, window);
                let rows = (layout.height / line_height).round() as usize;
                let rows = rows.clamp(input.min_rows.max(1), input.max_rows.max(1));
                size(width, line_height * rows as f32)
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let style = window.text_style();
        let line_height = window.line_height();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let (text, runs) = input.display_runs(&style);
        let layout = AreaLayout::shape(
            text,
            &runs,
            font_size,
            line_height,
            bounds.size.width,
            window,
        );
        let selected = input.selected_range.clone();
        let cursor_at = layout.position(input.cursor_offset());

        // Keep the cursor's row in view, never scrolling past the text.
        let mut scroll_y = input.scroll_y;
        if cursor_at.y < scroll_y {
            scroll_y = cursor_at.y;
        } else if cursor_at.y + line_height - scroll_y > bounds.size.height {
            scroll_y = cursor_at.y + line_height - bounds.size.height;
        }
        scroll_y = scroll_y.clamp(px(0.), (layout.height - bounds.size.height).max(px(0.)));

        let origin = point(bounds.left(), bounds.top() - scroll_y);
        let at = |p: Point<Pixels>| point(origin.x + p.x, origin.y + p.y);
        let (cursor, selections) = if selected.is_empty() {
            let quad = fill(
                Bounds::new(at(cursor_at), size(px(1.5), line_height)),
                color(theme().base.accent),
            );
            (Some(quad), Vec::new())
        } else {
            let tint = color(theme().base.accent_dim);
            let (start, end) = (
                layout.position(selected.start),
                layout.position(selected.end),
            );
            let rect = |from: Point<Pixels>, to: Point<Pixels>| {
                fill(Bounds::from_corners(at(from), at(to)), tint)
            };
            let right = bounds.size.width;
            let quads = if start.y == end.y {
                vec![rect(start, point(end.x, end.y + line_height))]
            } else {
                let mut quads = vec![rect(start, point(right, start.y + line_height))];
                if end.y > start.y + line_height {
                    quads.push(rect(
                        point(px(0.), start.y + line_height),
                        point(right, end.y),
                    ));
                }
                quads.push(rect(
                    point(px(0.), end.y),
                    point(end.x, end.y + line_height),
                ));
                quads
            };
            (None, quads)
        };
        AreaPrepaint {
            layout,
            cursor,
            selections,
            scroll_y,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let scroll_y = prepaint.scroll_y;
        let layout = &prepaint.layout;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for quad in prepaint.selections.drain(..) {
                window.paint_quad(quad);
            }
            for (line, top) in layout.lines.iter().zip(&layout.tops) {
                let origin = point(bounds.left(), bounds.top() + *top - scroll_y);
                let _ = line.paint(
                    origin,
                    layout.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            if focus_handle.is_focused(window) {
                if let Some(cursor) = prepaint.cursor.take() {
                    window.paint_quad(cursor);
                }
            }
        });
        let layout = prepaint.layout.clone();
        self.input.update(cx, |input, _cx| {
            input.area = Some(layout);
            input.last_bounds = Some(bounds);
            input.scroll_y = scroll_y;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::hard_lines;

    #[test]
    fn hard_lines_split_on_newlines_and_keep_a_trailing_empty_line() {
        assert_eq!(hard_lines(""), vec![0..0]);
        assert_eq!(hard_lines("ab"), vec![0..2]);
        assert_eq!(hard_lines("ab\ncd"), vec![0..2, 3..5]);
        assert_eq!(hard_lines("ab\n"), vec![0..2, 3..3]);
        assert_eq!(hard_lines("\n\n"), vec![0..0, 1..1, 2..2]);
    }
}
