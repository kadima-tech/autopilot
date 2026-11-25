//! The rules of a window screenshot: the command-line flags that ask for one,
//! when a window has stopped changing, and
//! where a web preview's own snapshot goes in it. The capture itself is
//! `autopilot_ui::harness`.

pub use autopilot_platform::screenshot::{Blank, Stats};

use std::path::PathBuf;
use std::time::Duration;

/// The flags every binary with a screenshot mode takes.
pub const CAPTURE_USAGE: &str =
    "--capture PATH [--capture-delay-ms N] [--exit-after-capture] [--capture-hidden]";

/// What `--capture` and its companions asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureFlags {
    pub path: Option<PathBuf>,
    /// How long the view gets to load its data before the capture starts.
    pub delay: Duration,
    /// Quit once the capture is done: status 0 with a PNG, 1 without.
    pub exit: bool,
    /// Never show the window. The capture reads the app's own frame, so
    /// nothing needs to be on screen.
    pub hidden: bool,
}

impl CaptureFlags {
    /// The app: the window stays open unless `--exit-after-capture`.
    pub fn app() -> Self {
        Self {
            path: None,
            delay: Duration::from_secs(5),
            exit: false,
            hidden: false,
        }
    }

    /// A fixture example: a capture is all the run is for, so it exits.
    pub fn fixture() -> Self {
        Self {
            path: None,
            delay: Duration::from_secs(2),
            exit: true,
            hidden: false,
        }
    }

    /// Take `arg` if it is a capture flag, reading its value from `next`.
    /// `Ok(false)` leaves the argument to the caller.
    pub fn accept(
        &mut self,
        arg: &str,
        mut next: impl FnMut() -> Option<String>,
    ) -> Result<bool, String> {
        match arg {
            "--capture" => {
                let path = next().ok_or("--capture needs a path")?;
                self.path = Some(PathBuf::from(path));
            }
            "--capture-delay-ms" => {
                let ms = next().ok_or("--capture-delay-ms needs a value")?;
                self.delay =
                    Duration::from_millis(ms.parse().map_err(|_| format!("bad delay {ms}"))?);
            }
            "--exit-after-capture" => self.exit = true,
            "--capture-hidden" => self.hidden = true,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The capture to run, if one was asked for.
    pub fn request(&self) -> Option<CaptureRequest> {
        self.path.clone().map(|path| CaptureRequest {
            path,
            delay: self.delay,
            exit: self.exit,
        })
    }

    /// Whether the window is to stay off screen: only a run that captures can
    /// do without one.
    pub fn hide_window(&self) -> bool {
        self.hidden && self.path.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    pub path: PathBuf,
    pub delay: Duration,
    pub exit: bool,
}

/// Convert BGRA pixels (what a Metal layer holds) to RGBA in place.
pub fn bgra_to_rgba(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
}

/// The most frames a capture draws while it waits for the window to settle.
pub const MAX_SETTLE_FRAMES: usize = 20;
/// The pause after each frame, for the GPU to finish it and for late glyphs,
/// images and loads to ask for another.
pub const SETTLE_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// Draw another frame.
    Wait,
    /// Two frames in a row were pixel-identical: the window is at rest.
    Still,
    /// The frames never repeated within the bound (an animation, a clock):
    /// the last one is the capture.
    Moving,
}

/// Decides when a window has stopped changing, from a digest of each frame.
#[derive(Debug, Clone)]
pub struct Settle {
    max_frames: usize,
    frames: usize,
    last: Option<u64>,
}

impl Default for Settle {
    fn default() -> Self {
        Self::new(MAX_SETTLE_FRAMES)
    }
}

impl Settle {
    pub fn new(max_frames: usize) -> Self {
        Self {
            max_frames: max_frames.max(2),
            frames: 0,
            last: None,
        }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn frame(&mut self, digest: u64) -> Settled {
        self.frames += 1;
        if self.last.replace(digest) == Some(digest) {
            Settled::Still
        } else if self.frames >= self.max_frames {
            Settled::Moving
        } else {
            Settled::Wait
        }
    }
}

/// A frame's digest for [`Settle`] (FNV-1a over its bytes).
pub fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The note on a capture of a window that never came to rest.
pub fn moving_note(frames: usize) -> String {
    format!(
        "the window was still changing after {frames} frames (an animation or a live clock); \
         this is the last frame drawn"
    )
}

/// A rectangle in image pixels; it may reach outside the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl PixelRect {
    /// A rectangle given in window points, at `scale` pixels per point.
    pub fn from_points(x: f32, y: f32, width: f32, height: f32, scale: f32) -> Self {
        let left = (x * scale).round() as i64;
        let top = (y * scale).round() as i64;
        Self {
            x: left,
            y: top,
            width: ((x + width) * scale).round() as i64 - left,
            height: ((y + height) * scale).round() as i64 - top,
        }
    }
}

/// Draw `source` (RGBA, `source_width` wide) into `dest` stretched over
/// `bounds`, keeping only what falls inside `clip` and the image: a web
/// preview's snapshot, placed where the window shows it. Returns how many
/// pixels were written.
pub fn overlay(
    dest: &mut [u8],
    dest_width: u32,
    source: &[u8],
    source_width: u32,
    bounds: PixelRect,
    clip: PixelRect,
) -> usize {
    let dest_width = i64::from(dest_width);
    let source_width = i64::from(source_width);
    if dest_width == 0 || source_width == 0 || bounds.width <= 0 || bounds.height <= 0 {
        return 0;
    }
    let dest_height = dest.len() as i64 / 4 / dest_width;
    let source_height = source.len() as i64 / 4 / source_width;
    if source_height == 0 {
        return 0;
    }
    let left = bounds.x.max(clip.x).max(0);
    let top = bounds.y.max(clip.y).max(0);
    let right = (bounds.x + bounds.width)
        .min(clip.x + clip.width)
        .min(dest_width);
    let bottom = (bounds.y + bounds.height)
        .min(clip.y + clip.height)
        .min(dest_height);
    let mut written = 0;
    for y in top..bottom {
        let source_y = ((y - bounds.y) * source_height / bounds.height).min(source_height - 1);
        for x in left..right {
            let source_x = ((x - bounds.x) * source_width / bounds.width).min(source_width - 1);
            let from = ((source_y * source_width + source_x) * 4) as usize;
            let to = ((y * dest_width + x) * 4) as usize;
            dest[to..to + 4].copy_from_slice(&source[from..from + 4]);
            written += 1;
        }
    }
    written
}

/// The note on a capture whose web preview could not be drawn into it.
pub fn preview_missing_note(bounds: PixelRect, reason: &str) -> String {
    format!(
        "the web preview at {},{} ({}x{} px) is NOT in this image: {reason}",
        bounds.x, bounds.y, bounds.width, bounds.height
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(
        mut flags: CaptureFlags,
        args: &[&str],
    ) -> Result<(CaptureFlags, Vec<String>), String> {
        let mut args = args.iter().map(|arg| (*arg).to_owned());
        let mut rest = Vec::new();
        while let Some(arg) = args.next() {
            if !flags.accept(&arg, || args.next())? {
                rest.push(arg);
            }
        }
        Ok((flags, rest))
    }

    #[test]
    fn capture_flags_are_taken_and_other_arguments_left() {
        let (flags, rest) = parse(
            CaptureFlags::app(),
            &[
                "--screen",
                "work",
                "--capture",
                "/tmp/a.png",
                "--capture-delay-ms",
                "250",
                "--exit-after-capture",
                "--capture-hidden",
            ],
        )
        .unwrap();
        assert_eq!(rest, ["--screen", "work"]);
        assert_eq!(
            flags.request(),
            Some(CaptureRequest {
                path: "/tmp/a.png".into(),
                delay: Duration::from_millis(250),
                exit: true,
            })
        );
        assert!(flags.hide_window());
    }

    #[test]
    fn the_app_stays_open_and_a_fixture_exits() {
        let (app, _) = parse(CaptureFlags::app(), &["--capture", "a.png"]).unwrap();
        let (fixture, _) = parse(CaptureFlags::fixture(), &["--capture", "a.png"]).unwrap();
        assert!(!app.request().unwrap().exit);
        assert!(fixture.request().unwrap().exit);
        assert_eq!(parse(CaptureFlags::app(), &[]).unwrap().0.request(), None);
    }

    #[test]
    fn a_missing_or_bad_value_is_refused() {
        assert!(parse(CaptureFlags::app(), &["--capture"]).is_err());
        assert!(parse(CaptureFlags::app(), &["--capture-delay-ms"]).is_err());
        assert_eq!(
            parse(CaptureFlags::app(), &["--capture-delay-ms", "soon"]).unwrap_err(),
            "bad delay soon"
        );
    }

    #[test]
    fn hiding_the_window_needs_a_capture() {
        let (flags, _) = parse(CaptureFlags::app(), &["--capture-hidden"]).unwrap();
        assert!(!flags.hide_window());
    }

    #[test]
    fn bgra_becomes_rgba() {
        let mut pixels = [1, 2, 3, 4, 10, 20, 30, 40];
        bgra_to_rgba(&mut pixels);
        assert_eq!(pixels, [3, 2, 1, 4, 30, 20, 10, 40]);
    }

    #[test]
    fn two_identical_frames_in_a_row_settle() {
        let mut settle = Settle::default();
        assert_eq!(settle.frame(1), Settled::Wait);
        assert_eq!(settle.frame(2), Settled::Wait);
        assert_eq!(settle.frame(2), Settled::Still);
        assert_eq!(settle.frames(), 3);
    }

    #[test]
    fn a_frame_that_repeats_an_older_one_does_not_settle() {
        let mut settle = Settle::default();
        assert_eq!(settle.frame(1), Settled::Wait);
        assert_eq!(settle.frame(2), Settled::Wait);
        assert_eq!(settle.frame(1), Settled::Wait);
    }

    #[test]
    fn a_window_that_keeps_changing_is_captured_at_the_bound() {
        let mut settle = Settle::new(4);
        assert_eq!(settle.frame(1), Settled::Wait);
        assert_eq!(settle.frame(2), Settled::Wait);
        assert_eq!(settle.frame(3), Settled::Wait);
        assert_eq!(settle.frame(4), Settled::Moving);
        assert!(moving_note(4).contains("after 4 frames"));
    }

    #[test]
    fn the_last_frame_of_the_bound_can_still_settle() {
        let mut settle = Settle::new(2);
        assert_eq!(settle.frame(7), Settled::Wait);
        assert_eq!(settle.frame(7), Settled::Still);
    }

    #[test]
    fn digests_differ_by_content() {
        assert_eq!(digest(&[1, 2, 3]), digest(&[1, 2, 3]));
        assert_ne!(digest(&[1, 2, 3]), digest(&[1, 2, 4]));
    }

    #[test]
    fn points_scale_to_pixels() {
        assert_eq!(
            PixelRect::from_points(10., 20., 30., 40., 2.),
            PixelRect {
                x: 20,
                y: 40,
                width: 60,
                height: 80
            }
        );
    }

    fn grid(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        pixel.repeat((width * height) as usize)
    }

    #[test]
    fn a_snapshot_is_stretched_over_its_bounds() {
        let mut dest = grid(4, 4, [0, 0, 0, 255]);
        let source = [1, 1, 1, 255, 2, 2, 2, 255];
        let bounds = PixelRect {
            x: 0,
            y: 1,
            width: 4,
            height: 2,
        };
        assert_eq!(overlay(&mut dest, 4, &source, 2, bounds, bounds), 8);
        let row = |y: usize| dest[y * 16..y * 16 + 16].to_vec();
        assert_eq!(row(0), grid(4, 1, [0, 0, 0, 255]));
        assert_eq!(
            row(1),
            [1, 1, 1, 255, 1, 1, 1, 255, 2, 2, 2, 255, 2, 2, 2, 255]
        );
        assert_eq!(row(2), row(1));
        assert_eq!(row(3), row(0));
    }

    #[test]
    fn a_snapshot_is_cut_to_its_clip_and_the_image() {
        let mut dest = grid(4, 4, [0, 0, 0, 255]);
        let source = grid(2, 2, [9, 9, 9, 255]);
        let bounds = PixelRect {
            x: -2,
            y: -2,
            width: 8,
            height: 8,
        };
        let clip = PixelRect {
            x: 1,
            y: 1,
            width: 10,
            height: 2,
        };
        assert_eq!(overlay(&mut dest, 4, &source, 2, bounds, clip), 6);
        assert_eq!(&dest[0..4], [0, 0, 0, 255]);
        assert_eq!(&dest[(4 + 1) * 4..(4 + 1) * 4 + 4], [9, 9, 9, 255]);
        assert_eq!(&dest[3 * 16..3 * 16 + 4], [0, 0, 0, 255]);
    }

    #[test]
    fn an_empty_snapshot_draws_nothing() {
        let mut dest = grid(2, 2, [0, 0, 0, 255]);
        let bounds = PixelRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        };
        assert_eq!(overlay(&mut dest, 2, &[], 0, bounds, bounds), 0);
    }

    #[test]
    fn a_missing_preview_is_named_with_its_place() {
        let bounds = PixelRect {
            x: 10,
            y: 20,
            width: 300,
            height: 200,
        };
        assert_eq!(
            preview_missing_note(bounds, "WebKit returned no snapshot"),
            "the web preview at 10,20 (300x200 px) is NOT in this image: WebKit returned no snapshot"
        );
    }
}
