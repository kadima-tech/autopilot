//! A pannable, zoomable view onto a plane of world coordinates: the node
//! canvases (project routing, the design canvas) draw everything through one
//! [`Viewport`], so zooming keeps the point under the pointer still and Fit
//! frames the content the same way everywhere.

/// A rectangle in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Rect {
    pub fn new(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Self {
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    pub fn width(&self) -> f64 {
        self.max_x - self.min_x
    }

    pub fn height(&self) -> f64 {
        self.max_y - self.min_y
    }

    /// The smallest rectangle holding both.
    pub fn union(self, other: Rect) -> Rect {
        Rect::new(
            self.min_x.min(other.min_x),
            self.min_y.min(other.min_y),
            self.max_x.max(other.max_x),
            self.max_y.max(other.max_y),
        )
    }

    /// Grown by `margin` on every side.
    pub fn inflate(self, margin: f64) -> Rect {
        Rect::new(
            self.min_x - margin,
            self.min_y - margin,
            self.max_x + margin,
            self.max_y + margin,
        )
    }

    /// Whether the two overlap (touching edges do not).
    pub fn intersects(&self, other: &Rect) -> bool {
        self.min_x < other.max_x
            && other.min_x < self.max_x
            && self.min_y < other.max_y
            && other.min_y < self.max_y
    }

    /// The union of every rectangle, or `None` for none.
    pub fn bounding(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
        rects.into_iter().reduce(Rect::union)
    }
}

/// The zoom levels a view allows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomRange {
    pub min: f64,
    pub max: f64,
}

impl ZoomRange {
    pub fn clamp(&self, zoom: f64) -> f64 {
        zoom.clamp(self.min, self.max)
    }
}

/// How much one scroll-wheel event zooms: a trackpad's exact pixel deltas
/// zoom smoothly in proportion (`pixels`), a mouse wheel's notches by a
/// fixed step each (`lines`); upward is in. One event never zooms by more
/// than a quarter, so a burst of momentum cannot jump.
pub fn wheel_zoom(pixels: f64, lines: f64) -> f64 {
    const PER_PIXEL: f64 = 0.002;
    const PER_LINE: f64 = 0.1;
    (pixels * PER_PIXEL + lines * PER_LINE)
        .exp()
        .clamp(0.8, 1.25)
}

/// Screen = world × zoom + pan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub zoom: f64,
    pub pan: (f64, f64),
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.0, 0.0),
        }
    }
}

impl Viewport {
    pub fn to_screen(&self, x: f64, y: f64) -> (f64, f64) {
        (x * self.zoom + self.pan.0, y * self.zoom + self.pan.1)
    }

    pub fn to_world(&self, x: f64, y: f64) -> (f64, f64) {
        ((x - self.pan.0) / self.zoom, (y - self.pan.1) / self.zoom)
    }

    /// A world length on screen.
    pub fn scale(&self, length: f64) -> f64 {
        length * self.zoom
    }

    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        self.pan = (self.pan.0 + dx, self.pan.1 + dy);
    }

    /// Zoom to `zoom` (clamped) keeping the screen point `anchor` over the
    /// same world point, as zooming toward the pointer does.
    pub fn zoom_at(&mut self, zoom: f64, anchor: (f64, f64), range: ZoomRange) {
        let next = range.clamp(zoom);
        let (wx, wy) = self.to_world(anchor.0, anchor.1);
        self.zoom = next;
        self.pan = (anchor.0 - wx * next, anchor.1 - wy * next);
    }

    /// The view that shows all of `content` centred in a `width` × `height`
    /// screen, with `margin` screen points around it, at the largest zoom in
    /// `range`.
    pub fn fit(content: Rect, width: f64, height: f64, margin: f64, range: ZoomRange) -> Self {
        let room_w = (width - margin * 2.0).max(1.0);
        let room_h = (height - margin * 2.0).max(1.0);
        let zoom = range
            .clamp((room_w / content.width().max(1.0)).min(room_h / content.height().max(1.0)));
        let centre = (
            (content.min_x + content.max_x) / 2.0,
            (content.min_y + content.max_y) / 2.0,
        );
        Self {
            zoom,
            pan: (
                width / 2.0 - centre.0 * zoom,
                height / 2.0 - centre.1 * zoom,
            ),
        }
    }

    /// The screen spacing of a dotted ground whose dots sit `pitch` world
    /// points apart, doubled until they are at least `min_gap` screen points
    /// apart: zooming out thins the dots, so the ground never costs more
    /// than a screenful at `min_gap`.
    pub fn grid_step(&self, pitch: f64, min_gap: f64) -> f64 {
        let mut step = self.scale(pitch).max(f64::EPSILON);
        while step < min_gap {
            step *= 2.;
        }
        step
    }

    /// The world a `width` × `height` screen shows: what is outside it need
    /// not be drawn.
    pub fn visible(&self, width: f64, height: f64) -> Rect {
        let (min_x, min_y) = self.to_world(0.0, 0.0);
        let (max_x, max_y) = self.to_world(width, height);
        Rect::new(min_x, min_y, max_x, max_y)
    }

    /// The view that puts the world point at the centre of the screen.
    pub fn centred_on(&self, x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            zoom: self.zoom,
            pan: (width / 2.0 - x * self.zoom, height / 2.0 - y * self.zoom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANGE: ZoomRange = ZoomRange {
        min: 0.25,
        max: 2.0,
    };

    #[test]
    fn the_wheel_zooms_in_proportion_and_never_jumps() {
        assert_eq!(wheel_zoom(0.0, 0.0), 1.0);
        let small = wheel_zoom(10.0, 0.0);
        assert!(small > 1.0 && small < 1.03);
        // Equal and opposite events cancel out, so zooming back returns.
        assert!((wheel_zoom(10.0, 0.0) * wheel_zoom(-10.0, 0.0) - 1.0).abs() < 1e-12);
        assert!((wheel_zoom(0.0, 1.0) - 1.1052).abs() < 1e-3);
        assert_eq!(wheel_zoom(5_000.0, 0.0), 1.25);
        assert_eq!(wheel_zoom(0.0, -40.0), 0.8);
    }

    #[test]
    fn the_visible_world_is_what_the_screen_shows() {
        let view = Viewport {
            zoom: 2.0,
            pan: (-100.0, 50.0),
        };
        let shown = view.visible(400.0, 300.0);
        assert_eq!(shown, Rect::new(50.0, -25.0, 250.0, 125.0));
        assert!(shown.intersects(&Rect::new(240.0, 100.0, 300.0, 200.0)));
        assert!(!shown.intersects(&Rect::new(250.0, 0.0, 300.0, 10.0)));
        assert!(!shown.intersects(&Rect::new(0.0, -100.0, 40.0, 200.0)));
    }

    #[test]
    fn screen_and_world_are_inverse() {
        let view = Viewport {
            zoom: 1.5,
            pan: (40.0, -10.0),
        };
        let (sx, sy) = view.to_screen(100.0, 50.0);
        assert_eq!((sx, sy), (190.0, 65.0));
        assert_eq!(view.to_world(sx, sy), (100.0, 50.0));
    }

    #[test]
    fn zooming_keeps_the_anchor_still_and_respects_the_range() {
        let mut view = Viewport::default();
        let before = view.to_world(300.0, 200.0);
        view.zoom_at(1.6, (300.0, 200.0), RANGE);
        assert_eq!(view.to_world(300.0, 200.0), before);
        view.zoom_at(9.0, (0.0, 0.0), RANGE);
        assert_eq!(view.zoom, 2.0);
    }

    #[test]
    fn fit_centres_the_content_at_the_largest_zoom_that_shows_it() {
        let content = Rect::new(0.0, 0.0, 1000.0, 500.0);
        let view = Viewport::fit(content, 520.0, 520.0, 10.0, RANGE);
        assert_eq!(view.zoom, 0.5);
        let (cx, cy) = view.to_screen(500.0, 250.0);
        assert_eq!((cx, cy), (260.0, 260.0));
        let small = Viewport::fit(Rect::new(0.0, 0.0, 10.0, 10.0), 500.0, 500.0, 0.0, RANGE);
        assert_eq!(small.zoom, 2.0, "never past the range");
    }

    #[test]
    fn the_ground_thins_out_instead_of_crowding_when_zoomed_out() {
        let at = |zoom| Viewport {
            zoom,
            pan: (0., 0.),
        };
        assert_eq!(at(1.0).grid_step(18., 12.), 18.);
        assert_eq!(at(0.5).grid_step(18., 12.), 18.);
        assert_eq!(at(0.25).grid_step(18., 12.), 18.);
        assert_eq!(at(0.6).grid_step(18., 12.), 18. * 0.6 * 2.);
        assert_eq!(at(3.0).grid_step(18., 12.), 54.);
    }

    #[test]
    fn bounding_unions_every_rect() {
        assert_eq!(Rect::bounding([]), None);
        let both = Rect::bounding([
            Rect::new(0.0, 0.0, 1.0, 1.0),
            Rect::new(-2.0, 3.0, 0.5, 4.0),
        ]);
        assert_eq!(both, Some(Rect::new(-2.0, 0.0, 1.0, 4.0)));
        assert_eq!(
            Rect::new(0.0, 0.0, 1.0, 1.0).inflate(1.0),
            Rect::new(-1.0, -1.0, 2.0, 2.0)
        );
    }
}
