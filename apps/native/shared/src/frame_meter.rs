//! How long a view's frames take, summarised per interaction: the
//! measurement behind a "the canvas is faster" claim. Frames closer together
//! than [`PAUSE`] are one burst (a zoom, a pan); the first frame after a
//! pause hands back the summary of the burst before it. A view turns the
//! meter on with an environment variable ([`FrameMeter::from_env`]).

use std::time::{Duration, Instant};

/// A gap this long between frames ends a burst.
pub const PAUSE: Duration = Duration::from_millis(400);
/// Bursts shorter than this many frames (a click, a hover) are not reported.
pub const MIN_FRAMES: usize = 10;

#[derive(Debug, Default)]
pub struct FrameMeter {
    samples: Vec<Duration>,
    last: Option<Instant>,
}

/// One burst's frame times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSummary {
    pub frames: usize,
    pub mean_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

impl std::fmt::Display for FrameSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "frames={} mean={:.2}ms p50={:.2}ms p95={:.2}ms max={:.2}ms",
            self.frames, self.mean_ms, self.p50_ms, self.p95_ms, self.max_ms
        )
    }
}

impl FrameMeter {
    /// A meter when the environment variable `name` is set to anything but
    /// `0` or empty; `None` (and nothing measured) otherwise.
    pub fn from_env(name: &str) -> Option<Self> {
        std::env::var(name)
            .ok()
            .filter(|value| !value.is_empty() && value != "0")
            .map(|_| Self::default())
    }

    /// Add a frame that took `frame` and ended at `at`; after a pause, the
    /// summary of the burst the pause ended.
    pub fn record(&mut self, at: Instant, frame: Duration) -> Option<FrameSummary> {
        let paused = self
            .last
            .is_some_and(|last| at.saturating_duration_since(last) >= PAUSE + frame);
        self.last = Some(at);
        let done = if paused {
            let burst = std::mem::take(&mut self.samples);
            (burst.len() >= MIN_FRAMES)
                .then(|| summarise(&burst))
                .flatten()
        } else {
            None
        };
        self.samples.push(frame);
        done
    }

    /// The frames recorded since the last summary, summarised now, and a
    /// fresh start: for a scripted run that knows where its phases end.
    pub fn take(&mut self) -> Option<FrameSummary> {
        self.last = None;
        summarise(&std::mem::take(&mut self.samples))
    }
}

/// Mean, median, 95th percentile (nearest rank) and maximum of `frames`.
pub fn summarise(frames: &[Duration]) -> Option<FrameSummary> {
    if frames.is_empty() {
        return None;
    }
    let mut ms: Vec<f64> = frames.iter().map(|d| d.as_secs_f64() * 1000.).collect();
    ms.sort_by(f64::total_cmp);
    let rank = |p: f64| ms[((p * ms.len() as f64).ceil() as usize).clamp(1, ms.len()) - 1];
    Some(FrameSummary {
        frames: ms.len(),
        mean_ms: ms.iter().sum::<f64>() / ms.len() as f64,
        p50_ms: rank(0.5),
        p95_ms: rank(0.95),
        max_ms: ms[ms.len() - 1],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_is_summarised_by_the_first_frame_after_a_pause() {
        let mut meter = FrameMeter::default();
        let start = Instant::now();
        let step = Duration::from_millis(16);
        for n in 1..=20u64 {
            let at = start + step * n as u32;
            assert_eq!(meter.record(at, Duration::from_millis(n)), None);
        }
        let after = start + step * 20 + PAUSE * 2;
        let summary = meter
            .record(after, Duration::from_millis(1))
            .expect("the pause ends the burst");
        assert_eq!(summary.frames, 20);
        assert_eq!(summary.p50_ms, 10.);
        assert_eq!(summary.p95_ms, 19.);
        assert_eq!(summary.max_ms, 20.);
        assert!((summary.mean_ms - 10.5).abs() < 1e-9);
    }

    #[test]
    fn a_short_burst_is_not_reported() {
        let mut meter = FrameMeter::default();
        let start = Instant::now();
        meter.record(start, Duration::from_millis(3));
        assert_eq!(
            meter.record(start + PAUSE * 2, Duration::from_millis(3)),
            None
        );
    }

    #[test]
    fn a_phase_is_summarised_when_it_is_taken() {
        let mut meter = FrameMeter::default();
        let start = Instant::now();
        meter.record(start, Duration::from_millis(4));
        meter.record(start + Duration::from_millis(16), Duration::from_millis(6));
        let phase = meter.take().expect("two frames");
        assert_eq!((phase.frames, phase.max_ms), (2, 6.));
        assert_eq!(meter.take(), None);
    }

    #[test]
    fn nothing_to_summarise_is_none() {
        assert_eq!(summarise(&[]), None);
    }
}
