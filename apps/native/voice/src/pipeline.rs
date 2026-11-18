//! What is done with every chunk of microphone audio: the wake detector
//! always hears it, and while a command is being captured the speech gate
//! and the command buffer do too. No device and no model is named here, so a
//! test drives it with fakes and synthetic samples.

use crate::audio::Clip;
use autopilot_shared::voice::Failure;
use std::collections::VecDeque;

/// Everything downstream of the microphone works at this rate, mono.
pub const RATE: u32 = 16_000;
/// Kept from before a capture starts: the wake phrase is recognised about
/// half a second after it ends, and a command often follows without a pause.
const PREROLL: usize = RATE as usize / 2;
/// Quiet kept on each side of a command, so no word is clipped. More than
/// this and a small speech model hears nothing in a one-word answer.
const MARGIN: usize = RATE as usize * 3 / 10;
/// A command longer than this is cut off and sent as it is.
const MAX_COMMAND: usize = RATE as usize * 30;
/// macOS hands a process without microphone access digital silence, not an
/// error. This much of it from the start is read as a refusal.
const REFUSED_AFTER: usize = RATE as usize * 3;

/// Hears the wake phrase in a continuous stream of 16 kHz mono audio.
pub trait WakeDetector: Send {
    /// `true` when the phrase was just heard.
    fn accept(&mut self, samples: &[f32]) -> bool;
}

/// Tells speech from silence in 16 kHz mono audio.
pub trait SpeechGate: Send {
    /// Whether someone is speaking as of the end of `samples`.
    fn accept(&mut self, samples: &[f32]) -> bool;
    /// Forget what was heard; a new command is starting.
    fn reset(&mut self);
    /// How many samples of speech it sits through before saying speech started.
    fn onset(&self) -> usize {
        0
    }
    /// How many samples of silence it sits through before saying speech ended.
    fn hangover(&self) -> usize {
        0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    Wake,
    SpeechStarted,
    /// The speaker paused long enough to be done, or ran past the limit.
    UtteranceEnded,
    Failed(Failure),
}

struct Capture {
    samples: Vec<f32>,
    speaking: bool,
    /// Speech has been heard since the capture started.
    spoken: bool,
    /// How much was buffered when the gate last said speech ended.
    paused_at: Option<usize>,
}

pub struct Pipeline {
    wake: Box<dyn WakeDetector>,
    gate: Box<dyn SpeechGate>,
    recent: VecDeque<f32>,
    capture: Option<Capture>,
    /// Samples of exact silence since the start; `None` once sound arrived.
    silent: Option<usize>,
}

impl Pipeline {
    pub fn new(wake: Box<dyn WakeDetector>, gate: Box<dyn SpeechGate>) -> Self {
        Self {
            wake,
            gate,
            recent: VecDeque::with_capacity(PREROLL),
            capture: None,
            silent: Some(0),
        }
    }

    pub fn feed(&mut self, samples: &[f32]) -> Vec<Heard> {
        let mut heard = Vec::new();
        if let Some(silent) = self.silent {
            if samples.iter().all(|sample| *sample == 0.) {
                let total = silent + samples.len();
                // Counted once: past the threshold it stops being checked.
                self.silent = (total < REFUSED_AFTER).then_some(total);
                if self.silent.is_none() {
                    heard.push(Heard::Failed(Failure::PermissionDenied));
                }
            } else {
                self.silent = None;
            }
        }
        if self.wake.accept(samples) {
            heard.push(Heard::Wake);
        }
        self.recent.extend(samples);
        let excess = self.recent.len().saturating_sub(PREROLL);
        self.recent.drain(..excess);

        let lead_in = MARGIN + self.gate.onset();
        if let Some(capture) = &mut self.capture {
            capture.samples.extend_from_slice(samples);
            let speech = self.gate.accept(samples);
            if speech && !capture.speaking {
                heard.push(Heard::SpeechStarted);
            } else if capture.speaking && !speech {
                capture.paused_at = Some(capture.samples.len());
                heard.push(Heard::UtteranceEnded);
            }
            capture.speaking = speech;
            capture.spoken |= speech;
            if !capture.spoken {
                let excess = capture.samples.len().saturating_sub(lead_in);
                capture.samples.drain(..excess);
            } else if speech && capture.samples.len() >= MAX_COMMAND {
                capture.speaking = false;
                heard.push(Heard::UtteranceEnded);
            }
        }
        heard
    }

    /// Start buffering a command. After the wake phrase the buffer begins
    /// with what was just heard; `true` when that already holds speech.
    pub fn start_capture(&mut self, after_wake: bool) -> bool {
        self.gate.reset();
        let mut capture = Capture {
            samples: Vec::new(),
            speaking: false,
            spoken: false,
            paused_at: None,
        };
        if after_wake {
            capture.samples.extend(self.recent.iter());
            capture.speaking = self.gate.accept(&capture.samples);
            capture.spoken = capture.speaking;
        }
        let speaking = capture.speaking;
        self.capture = Some(capture);
        speaking
    }

    pub fn stop_capture(&mut self) {
        self.capture = None;
    }

    /// End the capture and hand over what it holds, without the silence the
    /// gate waited through; `None` when there was none, or it never heard
    /// speech.
    pub fn take_clip(&mut self) -> Option<Clip> {
        let capture = self.capture.take()?;
        let end = match capture.paused_at {
            Some(at) if !capture.speaking => {
                at.saturating_sub(self.gate.hangover().saturating_sub(MARGIN))
            }
            _ => capture.samples.len(),
        };
        capture
            .spoken
            .then(|| Clip::from_mono(&capture.samples[..end], RATE))
    }

    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// Play a recording through the pipeline the way the app drives it, for
    /// the tests and measurements that have no microphone: a follow-up
    /// captured after a second of quiet or, with `after_wake`, whatever
    /// follows the moment the wake phrase is recognised. An error says why
    /// the app would have had nothing to transcribe.
    pub fn replay(&mut self, speech: &[f32], after_wake: bool) -> Result<Clip, &'static str> {
        const CHUNK: usize = RATE as usize / 100;
        let quiet = vec![0.0005f32; RATE as usize * 3];
        if !after_wake {
            self.start_capture(false);
        }
        let (mut woken, mut ended) = (!after_wake, false);
        for chunk in quiet[..RATE as usize]
            .chunks(CHUNK)
            .chain(speech.chunks(CHUNK))
            .chain(quiet.chunks(CHUNK))
        {
            for heard in self.feed(chunk) {
                match heard {
                    Heard::Wake if !woken => {
                        woken = true;
                        self.start_capture(true);
                    }
                    Heard::UtteranceEnded => ended = true,
                    _ => {}
                }
            }
            if ended {
                break;
            }
        }
        let clip = self.take_clip();
        for chunk in quiet.chunks(CHUNK) {
            self.feed(chunk);
        }
        match clip {
            _ if !woken => Err("the wake phrase was not heard"),
            Some(clip) if ended => Ok(clip),
            _ => Err("no command was heard"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Fires on a chunk whose first sample is 9.0.
    struct FakeWake;
    impl WakeDetector for FakeWake {
        fn accept(&mut self, samples: &[f32]) -> bool {
            samples.first() == Some(&9.)
        }
    }

    /// Speech is any chunk louder than 0.5; counts its resets.
    struct FakeGate {
        resets: Arc<Mutex<usize>>,
        hangover: usize,
    }
    /// How long the fake takes to notice speech.
    const ONSET: usize = 800;
    impl SpeechGate for FakeGate {
        fn accept(&mut self, samples: &[f32]) -> bool {
            samples.last().is_some_and(|sample| sample.abs() > 0.5)
        }
        fn reset(&mut self) {
            *self.resets.lock().unwrap() += 1;
        }
        fn onset(&self) -> usize {
            ONSET
        }
        fn hangover(&self) -> usize {
            self.hangover
        }
    }

    fn pipeline_with_hangover(hangover: usize) -> (Pipeline, Arc<Mutex<usize>>) {
        let resets = Arc::new(Mutex::new(0));
        let gate = FakeGate {
            resets: resets.clone(),
            hangover,
        };
        (Pipeline::new(Box::new(FakeWake), Box::new(gate)), resets)
    }

    fn pipeline() -> (Pipeline, Arc<Mutex<usize>>) {
        pipeline_with_hangover(0)
    }

    const QUIET: [f32; 1_600] = [0.01; 1_600];
    const LOUD: [f32; 1_600] = [0.8; 1_600];

    #[test]
    fn only_the_wake_detector_listens_until_a_capture_starts() {
        let (mut pipeline, _) = pipeline();
        assert_eq!(pipeline.feed(&LOUD), [], "speech alone is not a command");
        let mut phrase = LOUD;
        phrase[0] = 9.;
        assert_eq!(pipeline.feed(&phrase), [Heard::Wake]);
        assert!(!pipeline.capturing());
        assert_eq!(pipeline.take_clip(), None);
    }

    #[test]
    fn a_command_is_captured_from_speech_to_the_pause_after_it() {
        let (mut pipeline, resets) = pipeline();
        assert!(!pipeline.start_capture(false));
        assert_eq!(*resets.lock().unwrap(), 1);
        assert_eq!(pipeline.feed(&QUIET), []);
        assert_eq!(pipeline.feed(&LOUD), [Heard::SpeechStarted]);
        assert_eq!(pipeline.feed(&LOUD), []);
        assert_eq!(pipeline.feed(&QUIET), [Heard::UtteranceEnded]);
        let clip = pipeline.take_clip().expect("a clip");
        assert_eq!(clip.rate, RATE);
        assert_eq!(clip.samples.len(), 4 * 1_600);
        assert!(!pipeline.capturing(), "taking the clip ends the capture");
    }

    #[test]
    fn silence_before_a_command_is_trimmed_to_the_margin() {
        let (mut pipeline, _) = pipeline();
        pipeline.start_capture(false);
        for _ in 0..100 {
            assert_eq!(pipeline.feed(&QUIET), []);
        }
        pipeline.feed(&LOUD);
        pipeline.feed(&QUIET);
        let clip = pipeline.take_clip().expect("a clip");
        assert_eq!(clip.samples.len(), MARGIN + ONSET + 2 * 1_600);
    }

    #[test]
    fn the_silence_the_gate_waited_through_is_cut_down_to_the_margin() {
        let (mut pipeline, _) = pipeline_with_hangover(MARGIN + 1_600);
        pipeline.start_capture(false);
        pipeline.feed(&LOUD);
        assert_eq!(pipeline.feed(&QUIET), [Heard::UtteranceEnded]);
        pipeline.feed(&QUIET);
        assert_eq!(pipeline.take_clip().expect("a clip").samples.len(), 1_600);

        let (mut pipeline, _) = pipeline_with_hangover(MARGIN + 1_600);
        pipeline.start_capture(false);
        pipeline.feed(&LOUD);
        pipeline.feed(&QUIET);
        pipeline.feed(&LOUD);
        assert_eq!(
            pipeline.take_clip().expect("a clip").samples.len(),
            3 * 1_600,
            "speech that resumed is kept whole"
        );
    }

    #[test]
    fn a_capture_that_never_heard_speech_has_no_clip() {
        let (mut pipeline, _) = pipeline();
        pipeline.start_capture(false);
        pipeline.feed(&QUIET);
        assert_eq!(pipeline.take_clip(), None);
    }

    #[test]
    fn a_capture_after_the_wake_phrase_starts_half_a_second_back() {
        let (mut pipeline, _) = pipeline();
        for _ in 0..10 {
            pipeline.feed(&QUIET);
        }
        pipeline.feed(&LOUD);
        assert!(pipeline.start_capture(true), "speech is already under way");
        assert_eq!(
            pipeline.feed(&LOUD),
            [],
            "the command was already under way when the capture began"
        );
        assert_eq!(pipeline.feed(&QUIET), [Heard::UtteranceEnded]);
        assert_eq!(
            pipeline.take_clip().expect("a clip").samples.len(),
            PREROLL + 2 * 1_600
        );
    }

    #[test]
    fn a_command_that_never_pauses_is_cut_at_thirty_seconds() {
        let (mut pipeline, _) = pipeline();
        pipeline.start_capture(false);
        let mut ended = 0;
        for _ in 0..(MAX_COMMAND / 1_600) {
            ended += pipeline
                .feed(&LOUD)
                .iter()
                .filter(|heard| **heard == Heard::UtteranceEnded)
                .count();
        }
        assert_eq!(ended, 1);
    }

    #[test]
    fn a_recording_replays_as_a_follow_up_or_after_the_wake_phrase() {
        let (mut pipeline, _) = pipeline();
        let clip = pipeline.replay(&LOUD, false).expect("a follow-up");
        assert_eq!(clip.samples.len(), MARGIN + ONSET + 1_600 + 160);
        assert!(!pipeline.capturing());

        assert_eq!(pipeline.replay(&QUIET, false), Err("no command was heard"));
        assert_eq!(pipeline.replay(&LOUD, true), Err("the wake phrase was not heard"));
        let mut phrase = [0.8f32; 3_200];
        phrase[0] = 9.;
        let clip = pipeline.replay(&phrase, true).expect("a command after the phrase");
        assert!(clip.samples.len() > 3_200, "it starts before the phrase was recognised");
    }

    #[test]
    fn stopping_a_capture_throws_the_audio_away() {
        let (mut pipeline, _) = pipeline();
        pipeline.start_capture(false);
        pipeline.feed(&LOUD);
        pipeline.stop_capture();
        assert_eq!(pipeline.take_clip(), None);
        assert_eq!(pipeline.feed(&LOUD), [], "the gate is not consulted");
    }

    #[test]
    fn three_seconds_of_digital_silence_from_the_start_is_a_refused_microphone() {
        let (mut pipeline, _) = pipeline();
        let zeros = [0f32; 16_000];
        assert_eq!(pipeline.feed(&zeros), []);
        assert_eq!(pipeline.feed(&zeros), []);
        assert_eq!(
            pipeline.feed(&zeros),
            [Heard::Failed(Failure::PermissionDenied)]
        );
        assert_eq!(pipeline.feed(&zeros), [], "said once");

        let (mut pipeline, _) = super::tests::pipeline();
        pipeline.feed(&QUIET);
        for _ in 0..5 {
            assert_eq!(pipeline.feed(&zeros), [], "a real microphone that goes quiet");
        }
    }
}
