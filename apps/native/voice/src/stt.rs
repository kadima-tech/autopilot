//! Speech to text: one trait, three engines the user picks between in
//! Settings › Voice. Each says in Settings where the audio goes.

use crate::audio::Clip;
use autopilot_shared::voice::settings::TRANSCRIBE_ENV;
use autopilot_shared::voice::{Failure, SttEngine, SttProvider, VoiceSettings};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub trait SpeechToText: Send + Sync {
    /// The words in `clip`; empty when it holds none.
    fn transcribe(&self, clip: &Clip) -> Result<String, Failure>;
}

/// The engine the settings choose.
pub fn engine(settings: &VoiceSettings) -> Box<dyn SpeechToText> {
    match settings.engine {
        SttEngine::OnDevice => Box::new(AppleStt),
        SttEngine::Command => Box::new(CommandStt {
            command: settings.transcribe_command(std::env::var(TRANSCRIBE_ENV).ok().as_deref()),
            dir: std::env::temp_dir(),
        }),
        SttEngine::ApiKey => Box::new(ApiKeyStt(settings.provider)),
    }
}

/// A file only this user can read, removed when dropped.
struct PrivateWav(PathBuf);

impl PrivateWav {
    fn stage(clip: &Clip, dir: &Path) -> Result<Self, Failure> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = dir.join(format!(
            "autopilot-voice-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let staged = Self(path);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged.0)
            .and_then(|mut file| file.write_all(&clip.wav()))
            .map_err(|e| Failure::Transcription(format!("could not stage audio: {e}")))?;
        Ok(staged)
    }
}

impl Drop for PrivateWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The user's own command, run through `sh` with the path of a 16-bit mono
/// WAV as its last argument; its stdout is the transcript.
pub struct CommandStt {
    pub command: Option<String>,
    /// Where the WAV is staged.
    pub dir: PathBuf,
}

impl SpeechToText for CommandStt {
    fn transcribe(&self, clip: &Clip) -> Result<String, Failure> {
        let command = self
            .command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .ok_or_else(|| {
                Failure::NotSetUp(format!(
                    "No transcription command is set. Enter one in Voice settings (or set {TRANSCRIBE_ENV}): it is given the path of a WAV file and prints the transcript."
                ))
            })?;
        let wav = PrivateWav::stage(clip, &self.dir)?;
        let fail = Failure::Transcription;
        let output = Command::new("sh")
            .arg("-c")
            .arg(format!("{command} \"$1\""))
            .arg("autopilot-transcribe")
            .arg(&wav.0)
            .stdin(Stdio::null())
            .output();
        drop(wav);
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
}

/// A hosted provider, with the key in the Keychain. Settings already stores
/// the provider and the key; sending audio to it is a later step.
pub struct ApiKeyStt(pub SttProvider);

impl SpeechToText for ApiKeyStt {
    fn transcribe(&self, _: &Clip) -> Result<String, Failure> {
        Err(Failure::NotSetUp(format!(
            "Speech to text through {} is not set up yet. Choose On-device or Whisper command in Voice settings.",
            self.0.label()
        )))
    }
}

/// Apple's recogniser, with on-device recognition required: the request
/// fails rather than leave this Mac.
pub struct AppleStt;

impl SpeechToText for AppleStt {
    fn transcribe(&self, clip: &Clip) -> Result<String, Failure> {
        #[cfg(target_os = "macos")]
        {
            let wav = PrivateWav::stage(clip, &std::env::temp_dir())?;
            apple::transcribe(&wav.0)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = clip;
            Err(Failure::NotSetUp(
                "On-device speech recognition needs macOS. Choose Whisper command in Voice settings.".into(),
            ))
        }
    }
}

#[cfg(target_os = "macos")]
pub mod apple {
    use super::Failure;
    use block2::RcBlock;
    use objc2::AnyThread;
    use objc2_foundation::{ns_string, NSBundle, NSError, NSLocale, NSOperationQueue, NSString, NSURL};
    use objc2_speech::{
        SFSpeechRecognitionResult, SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
        SFSpeechURLRecognitionRequest,
    };
    use std::path::Path;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;

    /// The wake phrase, the models and the reply voice are English.
    const LOCALE: &str = "en-US";
    const ANSWER_WITHIN: Duration = Duration::from_secs(30);
    /// How long the system's permission prompt may stay open.
    const DECIDE_WITHIN: Duration = Duration::from_secs(120);
    /// `kAFAssistantErrorDomain` "No speech detected".
    const NO_SPEECH: isize = 1110;

    const NOT_BUNDLED: &str = "On-device speech recognition needs Autopilot to run as its app bundle (start it with `pnpm native`). Choose Whisper command in Voice settings otherwise.";

    /// macOS kills a process that asks for speech recognition without this
    /// key, so an unbundled development binary must never ask.
    pub fn usage_described() -> bool {
        NSBundle::mainBundle()
            .objectForInfoDictionaryKey(ns_string!("NSSpeechRecognitionUsageDescription"))
            .is_some()
    }

    /// Whether recognition is allowed, asking the user the first time.
    fn authorize() -> Result<(), Failure> {
        if !usage_described() {
            return Err(Failure::NotSetUp(NOT_BUNDLED.into()));
        }
        let mut status = unsafe { SFSpeechRecognizer::authorizationStatus() };
        if status == SFSpeechRecognizerAuthorizationStatus::NotDetermined {
            let (answer, answered) = channel();
            let handler = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
                let _ = answer.send(status);
            });
            unsafe { SFSpeechRecognizer::requestAuthorization(&handler) };
            status = answered
                .recv_timeout(DECIDE_WITHIN)
                .unwrap_or(SFSpeechRecognizerAuthorizationStatus::NotDetermined);
        }
        if status == SFSpeechRecognizerAuthorizationStatus::Authorized {
            Ok(())
        } else {
            Err(Failure::SpeechAccessDenied)
        }
    }

    pub fn transcribe(wav: &Path) -> Result<String, Failure> {
        authorize()?;
        let unavailable = |why: &str| {
            Failure::NotSetUp(format!(
                "On-device speech recognition is not available: {why}. Choose Whisper command in Voice settings, or add English dictation under System Settings › Keyboard › Dictation."
            ))
        };
        let recognizer = unsafe {
            SFSpeechRecognizer::initWithLocale(
                SFSpeechRecognizer::alloc(),
                &NSLocale::localeWithLocaleIdentifier(ns_string!(LOCALE)),
            )
        }
        .ok_or_else(|| unavailable("English is not supported here"))?;
        if !unsafe { recognizer.supportsOnDeviceRecognition() } {
            return Err(unavailable("this Mac has no on-device English model"));
        }
        if !unsafe { recognizer.isAvailable() } {
            return Err(unavailable("the recogniser is busy or switched off"));
        }
        let path = NSString::from_str(&wav.to_string_lossy());
        let request = unsafe {
            SFSpeechURLRecognitionRequest::initWithURL(
                SFSpeechURLRecognitionRequest::alloc(),
                &NSURL::fileURLWithPath(&path),
            )
        };
        let (answer, answered) = channel::<Result<String, String>>();
        let handler = RcBlock::new(
            move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
                // SAFETY: the framework passes valid objects or null, alive for the call.
                if let Some(error) = unsafe { error.as_ref() } {
                    let _ = answer.send(if error.code() == NO_SPEECH {
                        Ok(String::new())
                    } else {
                        Err(error.localizedDescription().to_string())
                    });
                } else if let Some(result) = unsafe { result.as_ref() } {
                    if unsafe { result.isFinal() } {
                        let text = unsafe { result.bestTranscription().formattedString() };
                        let _ = answer.send(Ok(text.to_string()));
                    }
                }
            },
        );
        let task = unsafe {
            request.setRequiresOnDeviceRecognition(true);
            request.setShouldReportPartialResults(false);
            // Its default is the main queue; a private one answers even when
            // the caller is the only thing keeping the main thread busy.
            recognizer.setQueue(&NSOperationQueue::new());
            recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler)
        };
        match answered.recv_timeout(ANSWER_WITHIN) {
            Ok(Ok(text)) => Ok(text.trim().to_owned()),
            Ok(Err(why)) => Err(Failure::Transcription(why)),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                unsafe { task.cancel() };
                Err(Failure::Transcription(
                    "the recogniser did not answer in 30 seconds".into(),
                ))
            }
        }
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

    fn empty_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autopilot-voice-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn with(command: Option<&str>, dir: &Path) -> Result<String, Failure> {
        CommandStt {
            command: command.map(str::to_owned),
            dir: dir.to_owned(),
        }
        .transcribe(&clip())
    }

    #[test]
    fn no_command_says_how_to_set_one_and_stages_nothing() {
        let dir = empty_dir("none");
        for command in [None, Some("  ")] {
            let Err(Failure::NotSetUp(why)) = with(command, &dir) else {
                panic!("expected a set-up message");
            };
            assert!(why.contains("AUTOPILOT_TRANSCRIBE_COMMAND") && why.contains("Voice settings"));
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn the_command_gets_the_wav_and_its_output_is_the_transcript() {
        let dir = empty_dir("ok");
        assert_eq!(with(Some("head -c 4"), &dir), Ok("RIFF".to_owned()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "audio removed");
    }

    #[test]
    fn a_failing_command_is_a_failure_and_still_removes_the_audio() {
        let dir = empty_dir("fail");
        let result = with(Some("echo model missing >&2; exit 3; :"), &dir);
        let Err(Failure::Transcription(why)) = result else {
            panic!("expected a transcription failure, got {result:?}");
        };
        assert!(why.contains('3') && why.contains("model missing"), "{why}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn the_settings_pick_the_engine_and_the_api_key_one_is_not_set_up_yet() {
        let mut settings = VoiceSettings {
            engine: SttEngine::ApiKey,
            provider: SttProvider::Xai,
            ..VoiceSettings::default()
        };
        let Err(Failure::NotSetUp(why)) = engine(&settings).transcribe(&clip()) else {
            panic!("expected a set-up message");
        };
        assert!(why.contains("xAI") && why.contains("not set up yet"), "{why}");

        settings.engine = SttEngine::Command;
        settings.command = "head -c 4".into();
        assert_eq!(engine(&settings).transcribe(&clip()), Ok("RIFF".to_owned()));
    }

    /// Reads the recogniser's state without asking for anything: no prompt,
    /// no audio.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_unbundled_binary_never_asks_for_speech_recognition() {
        assert!(!apple::usage_described(), "a test binary has no Info.plist key");
        let Err(Failure::NotSetUp(why)) = AppleStt.transcribe(&clip()) else {
            panic!("expected a set-up message");
        };
        assert!(why.contains("app bundle"), "{why}");
    }
}
