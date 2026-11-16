//! The platform half of voice: the microphone, the transcription command and
//! the speaker. The lifecycle and wording are `autopilot_shared::voice`; this
//! only does the work it asks for. Capture lives on its own thread (a cpal
//! stream is not `Send`) and exists only between `Recorder::start` and
//! `Recorder::stop`, so nothing is heard outside the recording state.

use autopilot_shared::voice::{Failure, Voice};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// The env var naming the transcription command. It is run through `sh` with
/// the path of a 16-bit mono WAV file as its last argument and prints the
/// transcript on stdout, so the user chooses the engine (and where audio goes).
pub const TRANSCRIBE_ENV: &str = "AUTOPILOT_TRANSCRIBE_COMMAND";

/// Everything one chat's voice input holds: the lifecycle, the open
/// microphone (only while recording), a clip awaiting a retry, and the reply
/// being read aloud.
#[derive(Default)]
pub struct Session {
    pub voice: Voice,
    pub recorder: Option<Recorder>,
    pub clip: Option<Clip>,
    pub speech: Option<Speech>,
    /// The last reply already spoken (or present when speaking was enabled).
    pub spoken: Option<String>,
}

impl Session {
    /// Drop the microphone and any held audio.
    pub fn discard_audio(&mut self) {
        self.recorder = None;
        self.clip = None;
    }
}

/// Recorded speech, mono 16-bit, held only in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub samples: Vec<i16>,
    pub rate: u32,
}

impl Clip {
    /// A recording of exact digital silence: macOS hands a process without
    /// microphone access zeros rather than an error.
    pub fn is_silent(&self) -> bool {
        self.samples.iter().all(|s| *s == 0)
    }

    pub fn wav(&self) -> Vec<u8> {
        let data = (self.samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data as usize);
        out.extend(b"RIFF");
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes()); // PCM
        out.extend(1u16.to_le_bytes()); // mono
        out.extend(self.rate.to_le_bytes());
        out.extend((self.rate * 2).to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.extend(self.samples.iter().flat_map(|s| s.to_le_bytes()));
        out
    }
}

/// Mix interleaved frames of any sample type down to mono 16-bit.
fn to_mono(frame_samples: &[f32], channels: usize) -> impl Iterator<Item = i16> + '_ {
    frame_samples.chunks(channels.max(1)).map(|frame| {
        let mean = frame.iter().sum::<f32>() / frame.len() as f32;
        (mean.clamp(-1., 1.) * i16::MAX as f32) as i16
    })
}

/// An open microphone. Dropping or stopping it ends capture.
pub struct Recorder {
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
    samples: Arc<Mutex<Vec<i16>>>,
    rate: u32,
}

impl Recorder {
    /// Open the default input and start capturing. Blocks until the stream is
    /// running or has failed, so call it off the UI thread.
    pub fn start() -> Result<Self, Failure> {
        let samples = Arc::new(Mutex::new(Vec::new()));
        let (stop, stopped) = channel::<()>();
        let (ready, started) = channel::<Result<u32, Failure>>();
        let sink = samples.clone();
        let thread = std::thread::spawn(move || {
            let open = || -> Result<(cpal::Stream, u32), Failure> {
                let device = cpal::default_host()
                    .default_input_device()
                    .ok_or_else(|| Failure::NoMicrophone("no input device".into()))?;
                let config = device
                    .default_input_config()
                    .map_err(|e| classify(&e.to_string()))?;
                let (rate, channels) = (config.sample_rate(), config.channels() as usize);
                let on_error = |e| eprintln!("autopilot voice: {e}");
                let stream = match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_input_stream(
                        &config.into(),
                        move |data: &[f32], _| push(&sink, data, channels),
                        on_error,
                        None,
                    ),
                    cpal::SampleFormat::I16 => device.build_input_stream(
                        &config.into(),
                        move |data: &[i16], _| {
                            let floats: Vec<f32> =
                                data.iter().map(|s| *s as f32 / i16::MAX as f32).collect();
                            push(&sink, &floats, channels)
                        },
                        on_error,
                        None,
                    ),
                    other => {
                        return Err(Failure::NoMicrophone(format!(
                            "unsupported sample format {other:?}"
                        )))
                    }
                }
                .map_err(|e| classify(&e.to_string()))?;
                stream.play().map_err(|e| classify(&e.to_string()))?;
                Ok((stream, rate))
            };
            match open() {
                Ok((stream, rate)) => {
                    let _ = ready.send(Ok(rate));
                    let _ = stopped.recv();
                    drop(stream);
                }
                Err(failure) => {
                    let _ = ready.send(Err(failure));
                }
            }
        });
        match started.recv() {
            Ok(Ok(rate)) => Ok(Self {
                stop,
                thread: Some(thread),
                samples,
                rate,
            }),
            Ok(Err(failure)) => Err(failure),
            Err(_) => Err(Failure::NoMicrophone("capture thread ended".into())),
        }
    }

    /// End capture and hand back what was heard.
    pub fn stop(mut self) -> Result<Clip, Failure> {
        self.close();
        let samples = std::mem::take(&mut *self.samples.lock().unwrap_or_else(|e| e.into_inner()));
        let clip = Clip {
            samples,
            rate: self.rate,
        };
        if clip.samples.is_empty() {
            Err(Failure::NoSpeech)
        } else if clip.is_silent() {
            Err(Failure::PermissionDenied)
        } else {
            Ok(clip)
        }
    }

    fn close(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.close();
    }
}

fn push(sink: &Mutex<Vec<i16>>, data: &[f32], channels: usize) {
    if let Ok(mut samples) = sink.lock() {
        samples.extend(to_mono(data, channels));
    }
}

fn classify(error: &str) -> Failure {
    let lower = error.to_lowercase();
    if lower.contains("permission") || lower.contains("denied") || lower.contains("not authorized")
    {
        Failure::PermissionDenied
    } else {
        Failure::NoMicrophone(error.to_owned())
    }
}

/// Transcribe with the configured command. The audio file is private to this
/// user, exists only while the command runs and is removed on every path.
pub fn transcribe(clip: &Clip) -> Result<String, Failure> {
    transcribe_with(
        std::env::var(TRANSCRIBE_ENV).ok().as_deref(),
        clip,
        &std::env::temp_dir(),
    )
}

pub fn transcribe_with(command: Option<&str>, clip: &Clip, dir: &Path) -> Result<String, Failure> {
    let command = command
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .ok_or(Failure::Unsupported)?;
    let path = dir.join(format!(
        "autopilot-voice-{}-{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    let fail = |why: String| Failure::Transcription(why);
    write_private(&path, &clip.wav()).map_err(|e| fail(format!("could not stage audio: {e}")))?;
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!("{command} \"$1\""))
        .arg("autopilot-transcribe")
        .arg(&path)
        .stdin(Stdio::null())
        .output();
    let _ = std::fs::remove_file(&path);
    let output = output.map_err(|e| fail(format!("could not run the command: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim().lines().last().unwrap_or("").to_owned();
        return Err(fail(match output.status.code() {
            Some(code) if detail.is_empty() => format!("the command exited with {code}"),
            Some(code) => format!("the command exited with {code}: {detail}"),
            None => "the command was interrupted".into(),
        }));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

/// A reply being read aloud through the system voice.
pub struct Speech(std::process::Child);

impl Speech {
    /// Read `text` aloud with `say`; `None` where there is no system voice.
    pub fn start(text: &str) -> Option<Self> {
        let mut child = Command::new("say")
            .args(["-f", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(text.as_bytes()).ok()?;
        Some(Self(child))
    }

    pub fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> Clip {
        Clip {
            samples: vec![0, 1000, -1000],
            rate: 16_000,
        }
    }

    fn empty_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("autopilot-voice-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn wav_has_a_pcm_header_and_the_samples() {
        let wav = clip().wav();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes([wav[48], wav[49]]), -1000);
    }

    #[test]
    fn frames_mix_down_to_mono() {
        let mono: Vec<i16> = to_mono(&[1., -1., 0.5, 0.5], 2).collect();
        assert_eq!(mono, [0, (0.5 * i16::MAX as f32) as i16]);
    }

    #[test]
    fn an_all_zero_clip_reads_as_a_denied_microphone() {
        let silent = Clip {
            samples: vec![0; 10],
            rate: 16_000,
        };
        assert!(silent.is_silent());
        assert!(!clip().is_silent());
        assert_eq!(classify("Permission denied"), Failure::PermissionDenied);
    }

    #[test]
    fn no_command_means_unsupported_and_stages_nothing() {
        let dir = empty_dir("none");
        assert_eq!(
            transcribe_with(None, &clip(), &dir),
            Err(Failure::Unsupported)
        );
        assert_eq!(
            transcribe_with(Some("  "), &clip(), &dir),
            Err(Failure::Unsupported)
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn the_command_gets_the_wav_and_its_output_is_the_transcript() {
        let dir = empty_dir("ok");
        let heard = transcribe_with(Some("head -c 4"), &clip(), &dir);
        assert_eq!(heard, Ok("RIFF".to_owned()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "audio removed");
    }

    #[test]
    fn a_failing_command_is_a_failure_and_still_removes_the_audio() {
        let dir = empty_dir("fail");
        let result = transcribe_with(Some("echo model missing >&2; exit 3; :"), &clip(), &dir);
        let Err(Failure::Transcription(why)) = result else {
            panic!("expected a transcription failure, got {result:?}");
        };
        assert!(why.contains('3') && why.contains("model missing"), "{why}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
}
