//! The multi-line layout of [`super::TextInput`]: hard lines split on `\n`,
//! each soft-wrapped to the field's width, growing from one row up to the
//! field's `max_rows` and scrolling vertically past that. With a heading the
//! first hard line is shaped larger and bold (a note's title), so every line
//! keeps its own height.

use super::TextInput;
use crate::theme::{color, theme};
use gpui::{
    fill, point, px, relative, size, App, AvailableSpace, Bounds, ElementId, ElementInputHandler,
    Entity, FontWeight, GlobalElementId, IntoElement, LayoutId, PaintQuad, Pixels, Point,
    SharedString, Style, TextAlign, TextRun, Window, WrappedLine,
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

/// How much larger the heading line is than the rest.
const HEADING_SCALE: f32 = 1.6;

/// `runs` cut at byte `at`: the runs before it and the runs from it on.
fn split_runs(runs: &[TextRun], at: usize) -> (Vec<TextRun>, Vec<TextRun>) {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let mut start = 0;
    for run in runs {
        let end = start + run.len;
        if end <= at {
            before.push(run.clone());
        } else if start >= at {
            after.push(run.clone());
        } else {
            before.push(TextRun {
                len: at - start,
                ..run.clone()
            });
            after.push(TextRun {
                len: end - at,
                ..run.clone()
            });
        }
        start = end;
    }
    (before, after)
}

/// The wrapped lines of the last paint, for hit-testing and IME bounds.
#[derive(Clone)]
pub struct AreaLayout {
    lines: Vec<WrappedLine>,
    starts: Vec<usize>,
    tops: Vec<Pixels>,
    /// Each hard line's row height: larger for a heading.
    heights: Vec<Pixels>,
    line_height: Pixels,
    height: Pixels,
}

impl AreaLayout {
    fn shape_lines(
        text: &str,
        runs: &[TextRun],
        font_size: Pixels,
        width: Pixels,
        window: &Window,
    ) -> Vec<WrappedLine> {
        window
            .text_system()
            .shape_text(
                SharedString::from(text.to_owned()),
                font_size,
                runs,
                Some(width),
                None,
            )
            .map(|lines| lines.into_vec())
            .unwrap_or_default()
    }

    fn shape(
        text: SharedString,
        runs: &[TextRun],
        font_size: Pixels,
        line_height: Pixels,
        width: Pixels,
        heading: bool,
        window: &Window,
    ) -> Self {
        let hard = hard_lines(&text);
        let starts: Vec<usize> = hard.iter().map(|r| r.start).collect();
        let (lines, heights) = if heading {
            let first = hard[0].end;
            let (head_runs, rest_runs) = split_runs(runs, first);
            let head_runs: Vec<TextRun> = head_runs
                .into_iter()
                .map(|mut run| {
                    run.font.weight = FontWeight::BOLD;
                    run
                })
                .collect();
            let mut lines = Self::shape_lines(
                &text[..first],
                &head_runs,
                font_size * HEADING_SCALE,
                width,
                window,
            );
            let mut heights = vec![line_height * HEADING_SCALE; lines.len()];
            if hard.len() > 1 {
                // The `\n` after the heading belongs to neither part.
                let (_, rest_runs) = split_runs(&rest_runs, 1);
                let rest =
                    Self::shape_lines(&text[first + 1..], &rest_runs, font_size, width, window);
                heights.extend(std::iter::repeat_n(line_height, rest.len()));
                lines.extend(rest);
            }
            (lines, heights)
        } else {
            let lines = Self::shape_lines(&text, runs, font_size, width, window);
            let heights = vec![line_height; lines.len()];
            (lines, heights)
        };
        let mut tops = Vec::with_capacity(lines.len());
        let mut height = px(0.);
        for (line, row) in lines.iter().zip(&heights) {
            tops.push(height);
            height += line.size(*row).height;
        }
        let starts = starts.into_iter().take(lines.len()).collect();
        Self {
            lines,
            starts,
            tops,
            heights,
            line_height,
            height: height.max(line_height),
        }
    }

    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    /// The row height at `offset`: the heading's on the first line.
    pub fn line_height_at(&self, offset: usize) -> Pixels {
        if self.lines.is_empty() {
            return self.line_height;
        }
        self.heights[self.line_of(offset)]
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
            .position_for_index(local, self.heights[ix])
            .unwrap_or_default();
        point(at.x, at.y + self.tops[ix])
    }

    /// The offset closest to `position` (relative to the text's origin).
    pub fn index_at(&self, position: Point<Pixels>) -> usize {
        let Some(last) = self.lines.len().checked_sub(1) else {
            return 0;
        };
        let y = position.y.max(px(0.));
        // Below the last line (a tall field's empty space) is the end.
        if y >= self.tops[last] + self.lines[last].size(self.heights[last]).height {
            return self.starts[last] + self.lines[last].len();
        }
        let ix = (0..=last)
            .find(|&ix| y < self.tops[ix] + self.lines[ix].size(self.heights[ix]).height)
            .unwrap_or(last);
        let local = point(position.x.max(px(0.)), y - self.tops[ix]);
        let index = match self.lines[ix].closest_index_for_position(local, self.heights[ix]) {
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
                let layout = AreaLayout::shape(
                    text,
                    &runs,
                    font_size,
                    line_height,
                    width,
                    input.heading,
                    window,
                );
                let low = line_height * input.min_rows.max(1) as f32;
                let high = line_height * input.max_rows.max(1) as f32;
                size(width, layout.height.clamp(low, high.max(low)))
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
            input.heading,
            window,
        );
        let selected = input.selected_range.clone();
        let cursor_at = layout.position(input.cursor_offset());
        let cursor_row = layout.line_height_at(input.cursor_offset());

        // Keep the cursor's row in view, never scrolling past the text.
        let mut scroll_y = input.scroll_y;
        if cursor_at.y < scroll_y {
            scroll_y = cursor_at.y;
        } else if cursor_at.y + cursor_row - scroll_y > bounds.size.height {
            scroll_y = cursor_at.y + cursor_row - bounds.size.height;
        }
        scroll_y = scroll_y.clamp(px(0.), (layout.height - bounds.size.height).max(px(0.)));

        let origin = point(bounds.left(), bounds.top() - scroll_y);
        let at = |p: Point<Pixels>| point(origin.x + p.x, origin.y + p.y);
        let (cursor, selections) = if selected.is_empty() {
            let quad = fill(
                Bounds::new(at(cursor_at), size(px(1.5), cursor_row)),
                color(theme().base.accent),
            );
            (Some(quad), Vec::new())
        } else {
            let tint = color(theme().base.accent_dim);
            let (start, end) = (
                layout.position(selected.start),
                layout.position(selected.end),
            );
            let (start_row, end_row) = (
                layout.line_height_at(selected.start),
                layout.line_height_at(selected.end),
            );
            let rect = |from: Point<Pixels>, to: Point<Pixels>| {
                fill(Bounds::from_corners(at(from), at(to)), tint)
            };
            let right = bounds.size.width;
            let quads = if start.y == end.y {
                vec![rect(start, point(end.x, end.y + end_row))]
            } else {
                let mut quads = vec![rect(start, point(right, start.y + start_row))];
                if end.y > start.y + start_row {
                    quads.push(rect(
                        point(px(0.), start.y + start_row),
                        point(right, end.y),
                    ));
                }
                quads.push(rect(point(px(0.), end.y), point(end.x, end.y + end_row)));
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
            for ((line, top), row) in layout.lines.iter().zip(&layout.tops).zip(&layout.heights) {
                let origin = point(bounds.left(), bounds.top() + *top - scroll_y);
                let _ = line.paint(origin, *row, TextAlign::Left, None, window, cx);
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
    use super::{hard_lines, split_runs};
    use gpui::{font, Hsla, TextRun};

    fn runs(lens: &[usize]) -> Vec<TextRun> {
        lens.iter()
            .map(|&len| TextRun {
                len,
                font: font("Helvetica"),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect()
    }

    fn lens(runs: &[TextRun]) -> Vec<usize> {
        runs.iter().map(|run| run.len).collect()
    }

    #[test]
    fn runs_split_at_a_byte_keep_every_byte_on_one_side() {
        let (before, after) = split_runs(&runs(&[3, 5]), 4);
        assert_eq!((lens(&before), lens(&after)), (vec![3, 1], vec![4]));
        let (before, after) = split_runs(&runs(&[3, 5]), 3);
        assert_eq!((lens(&before), lens(&after)), (vec![3], vec![5]));
        let (before, after) = split_runs(&runs(&[8]), 0);
        assert_eq!((lens(&before), lens(&after)), (vec![], vec![8]));
    }

    #[test]
    fn hard_lines_split_on_newlines_and_keep_a_trailing_empty_line() {
        assert_eq!(hard_lines(""), vec![0..0]);
        assert_eq!(hard_lines("ab"), vec![0..2]);
        assert_eq!(hard_lines("ab\ncd"), vec![0..2, 3..5]);
        assert_eq!(hard_lines("ab\n"), vec![0..2, 3..3]);
        assert_eq!(hard_lines("\n\n"), vec![0..0, 1..1, 2..2]);
    }
}
