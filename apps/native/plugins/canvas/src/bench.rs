//! Measuring the canvas, for development. Nothing here runs unless one of
//! these environment variables is set:
//!
//! - `AUTOPILOT_CANVAS_METER=1` prints, after each zoom or pan, how long its
//!   frames took: from building the canvas's elements to painting the last
//!   of them, layout and paint included.
//! - `AUTOPILOT_CANVAS_BENCH=1` drives the canvas itself once it has opened
//!   and settled, one step per frame: zoom in from Fit to about 5×, out to
//!   the minimum, back to Fit, pan at Fit, zoom in to 2× Fit and pan there.
//!   Each phase prints its frame times (`[canvas bench] …`), then `done`.
//!   It needs no input, so it runs the same with the screen locked.
//! - `AUTOPILOT_CANVAS_ZOOM=<factor>` zooms the first Fit by `factor` about
//!   the canvas's centre, to capture a screen at a given zoom.

use autopilot_shared::frame_meter::FrameMeter;
use gpui::{canvas, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long the opened canvas is left to settle (layouts, stills) before
/// the scripted run starts.
const SETTLE: Duration = Duration::from_secs(4);
/// One scripted zoom step, about the canvas's centre.
const ZOOM_STEP: f64 = 1.04;
/// One scripted pan step, in screen points.
const PAN_STEP: f64 = 12.;

/// What one frame of the scripted run does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    /// The phase named here starts; the one before it is reported.
    Phase(&'static str),
    Zoom(f64),
    Pan(f64, f64),
}

/// The scripted run, in order.
pub(super) fn script() -> VecDeque<Step> {
    let mut steps = VecDeque::new();
    let zoom = |steps: &mut VecDeque<Step>, name, factor, count| {
        steps.push_back(Step::Phase(name));
        steps.extend(std::iter::repeat_n(Step::Zoom(factor), count));
    };
    zoom(&mut steps, "zoom in from fit", ZOOM_STEP, 40);
    zoom(&mut steps, "zoom out to the minimum", 1. / ZOOM_STEP, 80);
    zoom(&mut steps, "zoom back to fit", ZOOM_STEP, 40);
    let pan = |steps: &mut VecDeque<Step>, name| {
        steps.push_back(Step::Phase(name));
        for (dx, dy) in [(1., 0.), (0., 1.), (-1., 0.), (0., -1.)] {
            steps.extend(std::iter::repeat_n(Step::Pan(dx * PAN_STEP, dy * PAN_STEP), 30));
        }
    };
    pan(&mut steps, "pan at fit");
    zoom(&mut steps, "zoom to 2x fit", ZOOM_STEP, 18);
    pan(&mut steps, "pan at 2x fit");
    steps.push_back(Step::Phase("done"));
    steps
}

/// The canvas's frame meter and, with `AUTOPILOT_CANVAS_BENCH`, its script.
pub(super) struct Probe {
    started: Cell<Option<Instant>>,
    frames: RefCell<FrameMeter>,
    script: RefCell<VecDeque<Step>>,
    /// The phase being measured, once the script has started.
    phase: Cell<Option<&'static str>>,
    /// When the canvas first showed its document, for [`SETTLE`].
    shown: Cell<Option<Instant>>,
    driving: Cell<bool>,
}

fn set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.is_empty() && value != "0")
}

impl Probe {
    pub(super) fn from_env() -> Option<Rc<Self>> {
        let bench = set("AUTOPILOT_CANVAS_BENCH");
        (bench || set("AUTOPILOT_CANVAS_METER")).then(|| {
            Rc::new(Probe {
                started: Cell::new(None),
                frames: RefCell::new(FrameMeter::default()),
                script: RefCell::new(if bench { script() } else { VecDeque::new() }),
                phase: Cell::new(None),
                shown: Cell::new(None),
                driving: Cell::new(false),
            })
        })
    }

    /// A frame starts (the canvas is rendering it).
    pub(super) fn start(&self) {
        self.started.set(Some(Instant::now()));
    }

    /// The scripted run's moves for this frame, once the document has been
    /// shown for [`SETTLE`]; `None` when there is no script (left), and an
    /// empty list while it settles. Reports each phase as it ends.
    pub(super) fn moves(&self, shown: bool) -> Option<Vec<Step>> {
        let mut script = self.script.borrow_mut();
        if script.is_empty() {
            return None;
        }
        if !shown {
            return Some(Vec::new());
        }
        let since = self.shown.get().unwrap_or_else(Instant::now);
        self.shown.set(Some(since));
        if since.elapsed() < SETTLE {
            return Some(Vec::new());
        }
        let mut moves = Vec::new();
        while let Some(step) = script.pop_front() {
            if let Step::Phase(next) = step {
                let summary = self.frames.borrow_mut().take();
                if let (Some(ended), Some(summary)) = (self.phase.replace(Some(next)), summary) {
                    eprintln!("[canvas bench] {ended}: {summary}");
                }
                if next == "done" {
                    eprintln!("[canvas bench] done");
                }
                continue;
            }
            moves.push(step);
            break;
        }
        Some(moves)
    }

    /// Whether the scripted run has steps left.
    pub(super) fn running(&self) -> bool {
        !self.script.borrow().is_empty()
    }

    /// Draw frames back to back until the scripted run is over, once.
    pub(super) fn drive(self: &Rc<Self>, window: &mut gpui::Window, cx: &mut gpui::App) {
        if self.driving.replace(true) || !self.running() {
            return;
        }
        let probe = self.clone();
        autopilot_ui::harness::drive_frames(window, cx, move || probe.running());
    }

    /// The first Fit's zoom factor, from `AUTOPILOT_CANVAS_ZOOM`.
    pub(super) fn initial_zoom() -> Option<f64> {
        std::env::var("AUTOPILOT_CANVAS_ZOOM")
            .ok()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|factor| factor.is_finite() && *factor > 0.)
    }

    /// Painted last, so it closes the frame.
    pub(super) fn finish(self: &Rc<Self>) -> impl IntoElement {
        let probe = self.clone();
        canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                let Some(started) = probe.started.take() else {
                    return;
                };
                let mut frames = probe.frames.borrow_mut();
                let burst = frames.record(Instant::now(), started.elapsed());
                // A scripted run reports its phases instead of bursts.
                if let (Some(summary), None) = (burst, probe.phase.get()) {
                    eprintln!("[canvas meter] {summary}");
                }
            },
        )
        .absolute()
        .size_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_returns_to_fit_and_ends_with_done() {
        let steps = script();
        let zoom: f64 = steps
            .iter()
            .take_while(|step| **step != Step::Phase("pan at fit"))
            .filter_map(|step| match step {
                Step::Zoom(factor) => Some(factor.ln()),
                _ => None,
            })
            .sum();
        assert!(zoom.abs() < 1e-9, "the zoom phases end back at Fit");
        let pans: (f64, f64) = steps
            .iter()
            .filter_map(|step| match step {
                Step::Pan(dx, dy) => Some((*dx, *dy)),
                _ => None,
            })
            .fold((0., 0.), |a, b| (a.0 + b.0, a.1 + b.1));
        assert_eq!(pans, (0., 0.), "each pan comes back to where it started");
        assert_eq!(steps.back(), Some(&Step::Phase("done")));
    }
}
