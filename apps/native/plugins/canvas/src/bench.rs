//! Dev-only: `AUTOPILOT_CANVAS_METER=1` meters zoom and pan frames, `AUTOPILOT_CANVAS_BENCH=1` runs a scripted zoom and pan, `AUTOPILOT_CANVAS_ZOOM=<factor>` zooms the first Fit.

use autopilot_shared::frame_meter::FrameMeter;
use gpui::{canvas, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Lets layouts and stills land before the scripted run starts.
const SETTLE: Duration = Duration::from_secs(4);
const ZOOM_STEP: f64 = 1.04;
/// Screen points.
const PAN_STEP: f64 = 12.;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    Phase(&'static str),
    Zoom(f64),
    Pan(f64, f64),
}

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

pub(super) struct Probe {
    started: Cell<Option<Instant>>,
    frames: RefCell<FrameMeter>,
    script: RefCell<VecDeque<Step>>,
    phase: Cell<Option<&'static str>>,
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

    pub(super) fn start(&self) {
        self.started.set(Some(Instant::now()));
    }

    /// `None` when there is no script left; empty while it settles.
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

    pub(super) fn running(&self) -> bool {
        !self.script.borrow().is_empty()
    }

    pub(super) fn drive(self: &Rc<Self>, window: &mut gpui::Window, cx: &mut gpui::App) {
        if self.driving.replace(true) || !self.running() {
            return;
        }
        let probe = self.clone();
        autopilot_ui::harness::drive_frames(window, cx, move || probe.running());
    }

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
