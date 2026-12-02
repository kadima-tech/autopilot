//! How the node canvases draw a line: dashes carried round bends and an
//! arrowhead at the end. The workflow canvas and the routing canvas both draw
//! their lines with these.

use gpui::{point, px, Hsla, PathBuilder, Pixels, Point, Window};

const ARROW: f32 = 7.;
const DASH: f32 = 6.;

/// Dashes along a line's points, carried round its bends.
pub fn paint_dashed(window: &mut Window, points: &[Point<Pixels>], width: Pixels, ink: Hsla) {
    let mut path = PathBuilder::stroke(width);
    // How far along the line the pen has come, where the next dash starts or
    // stops, and whether the pen is down.
    let (mut walked, mut next, mut drawing) = (0., 0., false);
    for pair in points.windows(2) {
        let (x0, y0) = (f32::from(pair[0].x), f32::from(pair[0].y));
        let (dx, dy) = (f32::from(pair[1].x) - x0, f32::from(pair[1].y) - y0);
        let length = (dx * dx + dy * dy).sqrt();
        if length < f32::EPSILON {
            continue;
        }
        let at = |distance: f32| {
            point(
                px(x0 + dx * distance / length),
                px(y0 + dy * distance / length),
            )
        };
        if drawing {
            path.move_to(at(0.));
        }
        while next - walked <= length {
            let here = at(next - walked);
            if drawing {
                path.line_to(here);
                next += DASH * 0.8;
            } else {
                path.move_to(here);
                next += DASH;
            }
            drawing = !drawing;
        }
        if drawing {
            path.line_to(at(length));
        }
        walked += length;
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, ink);
    }
}

/// A filled arrowhead at the line's end, pointing the way the line arrives.
pub fn paint_arrow(window: &mut Window, points: &[Point<Pixels>], ink: Hsla) {
    let Some(end) = points.last() else {
        return;
    };
    let (ex, ey) = (f32::from(end.x), f32::from(end.y));
    let reach = |point: &&Point<Pixels>| {
        let (dx, dy) = (ex - f32::from(point.x), ey - f32::from(point.y));
        dx * dx + dy * dy >= ARROW * ARROW * 4.
    };
    let Some(start) = points.iter().rev().find(reach) else {
        return;
    };
    let (dx, dy) = (ex - f32::from(start.x), ey - f32::from(start.y));
    let length = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = (dx / length, dy / length);
    let (bx, by) = (ex - ux * ARROW, ey - uy * ARROW);
    let mut path = PathBuilder::fill();
    path.move_to(point(px(ex), px(ey)));
    path.line_to(point(
        px(bx - uy * ARROW * 0.55),
        px(by + ux * ARROW * 0.55),
    ));
    path.line_to(point(
        px(bx + uy * ARROW * 0.55),
        px(by - ux * ARROW * 0.55),
    ));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, ink);
    }
}
