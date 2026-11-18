//! The on-device models, through sherpa-onnx: keyword spotting for the wake
//! phrase, Silero VAD for where speech starts and stops, and the offline
//! recogniser that turns a command into text.

use crate::audio::Clip;
use crate::pipeline::{SpeechGate, WakeDetector, RATE};
use crate::stt::SpeechToText;
use autopilot_shared::voice::models::{Manifest, Model, WakeTuning};
use autopilot_shared::voice::{Failure, SttEngine};
use sherpa_onnx::{
    KeywordSpotter, KeywordSpotterConfig, LinearResampler, OfflineRecognizer,
    OfflineRecognizerConfig, OnlineStream, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector, Wave,
};
use std::path::Path;

/// Silero's frame at 16 kHz.
const VAD_WINDOW: usize = 512;
/// A pause this long ends a command.
const END_OF_UTTERANCE_SECONDS: f32 = 0.8;
/// Sound this long counts as speech. "Stop" is over in a quarter of a second.
const START_OF_SPEECH_SECONDS: f32 = 0.1;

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
                min_speech_duration: START_OF_SPEECH_SECONDS,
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

    fn onset(&self) -> usize {
        (START_OF_SPEECH_SECONDS * RATE as f32) as usize + VAD_WINDOW
    }

    fn hangover(&self) -> usize {
        (END_OF_UTTERANCE_SECONDS * RATE as f32) as usize
    }
}

/// A command is a few seconds long; two threads halve the wait for it and
/// leave the rest of the Mac to the work being talked about.
const STT_THREADS: i32 = 2;

/// A speech-to-text model that takes a whole utterance at once.
pub struct SherpaStt(OfflineRecognizer);

impl SherpaStt {
    /// The installed model `engine` runs. Loading takes a moment; keep it.
    pub fn load(manifest: &Manifest, root: &Path, engine: SttEngine) -> Result<Self, Failure> {
        let (model, files) = manifest.stt(root, engine).ok_or(Failure::ModelMissing)?;
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.transducer.encoder = text(model.file(root, &files.encoder));
        config.model_config.transducer.decoder = text(model.file(root, &files.decoder));
        config.model_config.transducer.joiner = text(model.file(root, &files.joiner));
        config.model_config.tokens = text(model.file(root, &files.tokens));
        config.model_config.model_type = files.model_type.clone();
        config.model_config.num_threads = STT_THREADS;
        config.model_config.provider = Some("cpu".into());
        Self::with_config(&config).ok_or_else(|| {
            Failure::NotSetUp(
                "The offline speech model could not be loaded. Remove the voice models in Voice settings and turn voice mode on again to fetch a fresh copy.".into(),
            )
        })
    }

    pub fn with_config(config: &OfflineRecognizerConfig) -> Option<Self> {
        OfflineRecognizer::create(config).map(Self)
    }

}

impl SpeechToText for SherpaStt {
    fn transcribe(&self, clip: &Clip) -> Result<String, Failure> {
        let stream = self.0.create_stream();
        stream.accept_waveform(clip.rate as i32, &clip.mono());
        self.0.decode(&stream);
        stream
            .get_result()
            .map(|result| result.text.trim().to_owned())
            .ok_or_else(|| Failure::Transcription("the offline model gave no answer".into()))
    }
}

/// The samples of a 16 kHz mono WAV file, for the tests and measurements
/// that run on recordings instead of a microphone.
pub fn recording(path: &Path) -> Result<Vec<f32>, String> {
    let wave = Wave::read(&path.to_string_lossy())
        .ok_or_else(|| format!("cannot read {}", path.display()))?;
    if wave.sample_rate() != RATE as i32 {
        return Err(format!("{} must be 16 kHz", path.display()));
    }
    Ok(wave.samples().to_vec())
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
    use crate::pipeline::Pipeline;
    use autopilot_shared::voice::models::{manifest, voice_dir};
    use autopilot_shared::voice::VoiceSettings;
    use std::path::PathBuf;

    /// Where the real models are: the folder the download test filled when
    /// `AUTOPILOT_VOICE_TEST_DOWNLOAD` names one, else the app's own.
    fn models() -> PathBuf {
        std::env::var_os("AUTOPILOT_VOICE_TEST_DOWNLOAD")
            .map(PathBuf::from)
            .or_else(voice_dir)
            .expect("a support directory")
    }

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
        let root = models();
        let read = |name: &str| {
            let path = std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
            recording(Path::new(&path)).unwrap()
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

    /// The default engine on what the capture pipeline hands it, as in the
    /// app: every WAV in `AUTOPILOT_VOICE_TEST_COMMANDS` (paths separated by
    /// `:`, made with `say -o`) is played through the real wake and speech
    /// detectors and its clip transcribed. A file whose name starts with
    /// `wake` begins with the wake phrase, which is what starts its capture.
    #[test]
    #[ignore = "needs the downloaded models and synthesised WAV files"]
    fn the_offline_engine_transcribes_what_the_pipeline_captures() {
        let root = models();
        let mut pipeline = Pipeline::new(
            Box::new(SherpaWake::load(manifest(), &root).expect("wake models")),
            Box::new(SileroGate::load(manifest(), &root).expect("the speech detector")),
        );
        let engine = crate::stt::engine(&VoiceSettings::default(), Some(&root));
        let started = std::time::Instant::now();
        engine.warm();
        println!("model ready in {} ms", started.elapsed().as_millis());
        let paths = std::env::var("AUTOPILOT_VOICE_TEST_COMMANDS")
            .expect("set AUTOPILOT_VOICE_TEST_COMMANDS");
        for path in paths.split(':').map(Path::new) {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let speech = recording(path).unwrap();
            let clip = match pipeline.replay(&speech, name.starts_with("wake")) {
                Ok(clip) => clip,
                Err(why) => {
                    println!("{name}: {why}");
                    continue;
                }
            };
            let started = std::time::Instant::now();
            let heard = engine.transcribe(&clip).expect("a transcript");
            println!(
                "{name}: {:.1} s clip -> {heard:?} in {} ms",
                clip.seconds(),
                started.elapsed().as_millis()
            );
            assert!(!heard.is_empty(), "{name} was heard as nothing");
        }
        crate::stt::unload();
    }

    #[test]
    fn a_missing_model_is_an_error_not_a_crash() {
        let empty = std::env::temp_dir().join(format!("ap-voice-none-{}", std::process::id()));
        assert_eq!(
            SherpaWake::load(manifest(), &empty).err().as_deref(),
            Some("no wake-phrase model is installed")
        );
        assert!(SileroGate::load(manifest(), &empty).is_err());
        assert_eq!(
            SherpaStt::load(manifest(), &empty, SttEngine::Offline).err(),
            Some(Failure::ModelMissing)
        );
    }

    #[test]
    fn audio_already_at_the_model_rate_is_passed_through() {
        let resampler = Resampler::new(RATE);
        assert_eq!(resampler.convert(vec![0.1, 0.2]), [0.1, 0.2]);
        let down = Resampler::new(48_000).convert(vec![0.; 4_800]);
        assert!((1_500..=1_700).contains(&down.len()), "{}", down.len());
    }
}
