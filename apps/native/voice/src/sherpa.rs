//! The on-device models, through sherpa-onnx: keyword spotting for the wake
//! phrase and Silero VAD for where speech starts and stops.

use crate::pipeline::{SpeechGate, WakeDetector, RATE};
use autopilot_shared::voice::models::{Manifest, Model, WakeTuning};
use sherpa_onnx::{
    KeywordSpotter, KeywordSpotterConfig, LinearResampler, OnlineStream, SileroVadModelConfig,
    VadModelConfig, VoiceActivityDetector,
};
use std::path::Path;

/// Silero's frame at 16 kHz.
const VAD_WINDOW: usize = 512;
/// A pause this long ends a command.
const END_OF_UTTERANCE_SECONDS: f32 = 0.8;

fn text(path: std::path::PathBuf) -> Option<String> {
    Some(path.to_string_lossy().into_owned())
}

/// Every installed wake model listening at once; the phrase counts when any
/// one of them hears it. Each keeps one stream for as long as it lives: a
/// fresh stream drops the first words it hears.
pub struct SherpaWake {
    ears: Vec<(KeywordSpotter, OnlineStream)>,
}

impl SherpaWake {
    pub fn load(manifest: &Manifest, root: &Path) -> Result<Self, String> {
        let ears = manifest
            .wake_models(root)
            .into_iter()
            .map(|model| ear(model, root, manifest.wake))
            .collect::<Result<Vec<_>, _>>()?;
        if ears.is_empty() {
            return Err("no wake-phrase model is installed".into());
        }
        Ok(Self { ears })
    }

    /// How many models are listening.
    pub fn ears(&self) -> usize {
        self.ears.len()
    }
}

fn ear(
    model: &Model,
    root: &Path,
    tuning: WakeTuning,
) -> Result<(KeywordSpotter, OnlineStream), String> {
    let files = model
        .wake
        .as_ref()
        .ok_or_else(|| format!("{} is not a wake model", model.name))?;
    let mut config = KeywordSpotterConfig::default();
    config.model_config.transducer.encoder = text(model.file(root, &files.encoder));
    config.model_config.transducer.decoder = text(model.file(root, &files.decoder));
    config.model_config.transducer.joiner = text(model.file(root, &files.joiner));
    config.model_config.tokens = text(model.file(root, &files.tokens));
    config.keywords_score = tuning.score;
    config.keywords_threshold = tuning.threshold;
    config.max_active_paths = tuning.max_active_paths;
    config.keywords_buf = Some(format!("{}\n", files.keywords));
    let spotter = KeywordSpotter::create(&config)
        .ok_or_else(|| format!("{} could not be loaded", model.name))?;
    let stream = spotter.create_stream();
    Ok((spotter, stream))
}

impl WakeDetector for SherpaWake {
    fn accept(&mut self, samples: &[f32]) -> bool {
        let mut heard = false;
        for (spotter, stream) in &self.ears {
            stream.accept_waveform(RATE as i32, samples);
            while spotter.is_ready(stream) {
                spotter.decode(stream);
            }
            heard |= spotter
                .get_result(stream)
                .is_some_and(|result| !result.keyword.is_empty());
        }
        if heard {
            // Otherwise the slower model reports the same utterance a moment later.
            for (spotter, stream) in &self.ears {
                spotter.reset(stream);
            }
        }
        heard
    }
}

pub struct SileroGate {
    vad: VoiceActivityDetector,
    pending: Vec<f32>,
}

impl SileroGate {
    pub fn load(manifest: &Manifest, root: &Path) -> Result<Self, String> {
        let model = manifest
            .vad(root)
            .ok_or("the speech detector model is not installed")?;
        let config = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: text(model),
                threshold: 0.5,
                min_silence_duration: END_OF_UTTERANCE_SECONDS,
                min_speech_duration: 0.25,
                window_size: VAD_WINDOW as i32,
                max_speech_duration: 30.0,
            },
            sample_rate: RATE as i32,
            num_threads: 1,
            provider: Some("cpu".into()),
            ..Default::default()
        };
        let vad = VoiceActivityDetector::create(&config, 60.0)
            .ok_or("the speech detector could not be loaded")?;
        Ok(Self {
            vad,
            pending: Vec::new(),
        })
    }
}

impl SpeechGate for SileroGate {
    fn accept(&mut self, samples: &[f32]) -> bool {
        self.pending.extend_from_slice(samples);
        let whole = self.pending.len() / VAD_WINDOW * VAD_WINDOW;
        for window in self.pending[..whole].chunks_exact(VAD_WINDOW) {
            self.vad.accept_waveform(window);
        }
        self.pending.drain(..whole);
        // Segments are not used: the pipeline keeps its own buffer.
        self.vad.clear();
        self.vad.detected()
    }

    fn reset(&mut self) {
        self.vad.reset();
        self.pending.clear();
    }
}

/// Turns the microphone's rate into the one the models take.
pub struct Resampler(Option<LinearResampler>);

impl Resampler {
    pub fn new(from: u32) -> Self {
        Self(
            (from != RATE)
                .then(|| LinearResampler::create(from as i32, RATE as i32))
                .flatten(),
        )
    }

    pub fn convert(&self, samples: Vec<f32>) -> Vec<f32> {
        match &self.0 {
            Some(resampler) => resampler.resample(&samples, false),
            None => samples,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::voice::models::{manifest, voice_dir};
    use sherpa_onnx::Wave;

    fn fed(detector: &mut dyn WakeDetector, samples: &[f32]) -> usize {
        samples
            .chunks(1_600)
            .filter(|chunk| detector.accept(chunk))
            .count()
    }

    /// The real detectors on speech synthesised to files: needs the models
    /// (turn voice mode on once) and WAVs made with
    /// `say -o x.wav --data-format=LEI16@16000 "…"`, named in
    /// `AUTOPILOT_VOICE_TEST_WAKE` (the wake phrase, then a command) and
    /// `AUTOPILOT_VOICE_TEST_OTHER` (unrelated speech). It opens no
    /// microphone and plays nothing.
    #[test]
    #[ignore = "needs the downloaded models and synthesised WAV files"]
    fn the_real_models_hear_the_phrase_and_the_end_of_speech() {
        let root = voice_dir().expect("a support directory");
        let read = |name: &str| {
            let path = std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
            let wave = Wave::read(&path).unwrap_or_else(|| panic!("cannot read {path}"));
            assert_eq!(wave.sample_rate(), RATE as i32, "{path} must be 16 kHz");
            wave.samples().to_vec()
        };
        let (phrase, other) = (
            read("AUTOPILOT_VOICE_TEST_WAKE"),
            read("AUTOPILOT_VOICE_TEST_OTHER"),
        );
        let quiet = vec![0.0005f32; RATE as usize * 2];

        let mut wake = SherpaWake::load(manifest(), &root).expect("wake models");
        println!("{} wake model(s) listening", wake.ears());
        // A fresh stream drops the first words it hears, so it hears other speech first.
        assert_eq!(fed(&mut wake, &other), 0, "unrelated speech fired");
        fed(&mut wake, &quiet);
        assert_eq!(fed(&mut wake, &phrase) + fed(&mut wake, &quiet), 1, "the phrase fires once");
        assert_eq!(fed(&mut wake, &other) + fed(&mut wake, &quiet), 0, "unrelated speech fired");

        let mut gate = SileroGate::load(manifest(), &root).expect("the speech detector");
        let mut states = Vec::new();
        for chunk in quiet.chunks(1_600).chain(other.chunks(1_600)).chain(quiet.chunks(1_600)) {
            let speaking = gate.accept(chunk);
            if states.last() != Some(&speaking) {
                states.push(speaking);
            }
        }
        assert_eq!(states.first(), Some(&false));
        assert_eq!(states.last(), Some(&false), "speech ends in the trailing quiet");
        assert!(states.contains(&true), "speech was detected");
    }

    #[test]
    fn a_missing_model_is_an_error_not_a_crash() {
        let empty = std::env::temp_dir().join(format!("ap-voice-none-{}", std::process::id()));
        assert_eq!(
            SherpaWake::load(manifest(), &empty).err().as_deref(),
            Some("no wake-phrase model is installed")
        );
        assert!(SileroGate::load(manifest(), &empty).is_err());
    }

    #[test]
    fn audio_already_at_the_model_rate_is_passed_through() {
        let resampler = Resampler::new(RATE);
        assert_eq!(resampler.convert(vec![0.1, 0.2]), [0.1, 0.2]);
        let down = Resampler::new(48_000).convert(vec![0.; 4_800]);
        assert!((1_500..=1_700).contains(&down.len()), "{}", down.len());
    }
}
