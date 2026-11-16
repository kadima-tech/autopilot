//! Talking to the supervising agent: the press-to-talk lifecycle, its wording
//! and what may be read aloud. Voice is only an input to the conversation that
//! already exists: a transcript lands in the composer as editable text and is
//! sent, if at all, like any typed message. Nothing here sends anything.
//!
//! [`Voice`] is a pure state machine. The platform layer asks it what to do
//! ([`Action`]) and reports what happened; capture exists only while the
//! phase is [`Phase::Recording`].

use crate::chat::{ChatEntry, ChatEntryKind, ChatRole};
use crate::markdown::{self, Block};
use regex::Regex;
use std::sync::OnceLock;

/// Where audio goes, shown beside the control so the user is never guessing.
pub const RETENTION: &str = "Audio stays in memory on this Mac while you record, goes only to \
the transcription command you set up, and is deleted as soon as the text arrives or you dismiss it.";
pub const TALK_LABEL: &str = "Talk";
pub const STOP_LABEL: &str = "Stop";
pub const SPEAK_LABEL: &str = "Speak replies";

/// Why voice input did not produce text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// macOS refused microphone access.
    PermissionDenied,
    /// No input device, or capture could not start.
    NoMicrophone(String),
    /// No transcription engine is configured here.
    Unsupported,
    /// The engine ran and failed.
    Transcription(String),
    /// The engine returned nothing; nothing is invented.
    NoSpeech,
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Failure::PermissionDenied => "Microphone access is off. Allow Autopilot under System Settings › Privacy & Security › Microphone, then try again. You can keep typing.".into(),
            Failure::NoMicrophone(why) => format!("The microphone could not start: {why}"),
            Failure::Unsupported => "Speech to text is not set up. Set AUTOPILOT_TRANSCRIBE_COMMAND to a command that prints the transcript of the audio file it is given. You can keep typing.".into(),
            Failure::Transcription(why) => format!("Transcription failed: {why}"),
            Failure::NoSpeech => "No speech was heard, so nothing was added.".into(),
        }
    }

    /// Retry re-transcribes the same recording only when that was the part
    /// that failed; every other failure starts a new capture.
    pub fn retains_audio(&self) -> bool {
        matches!(self, Failure::Transcription(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    /// Asking the OS for the microphone.
    Requesting,
    Recording,
    Transcribing,
    Failed(Failure),
}

/// What the platform layer must do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    StartCapture,
    /// End capture and transcribe what was heard.
    StopAndTranscribe,
    Transcribe,
    /// Throw the audio away.
    Discard,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Voice {
    phase: Phase,
    pub speak_replies: bool,
}

impl Voice {
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn is_recording(&self) -> bool {
        self.phase == Phase::Recording
    }

    /// Busy phases leave the control inert except Stop while recording.
    pub fn is_busy(&self) -> bool {
        matches!(self.phase, Phase::Requesting | Phase::Transcribing)
    }

    /// The control: starts, stops or retries.
    pub fn press(&mut self) -> Option<Action> {
        match self.phase.clone() {
            Phase::Idle => self.go(Phase::Requesting, Action::StartCapture),
            Phase::Recording => self.go(Phase::Transcribing, Action::StopAndTranscribe),
            Phase::Failed(failure) if failure.retains_audio() => {
                self.go(Phase::Transcribing, Action::Transcribe)
            }
            Phase::Failed(_) => self.go(Phase::Requesting, Action::StartCapture),
            Phase::Requesting | Phase::Transcribing => None,
        }
    }

    /// Dismiss: leave without text. Recording and a held clip are
    /// discarded.
    pub fn cancel(&mut self) -> Option<Action> {
        match self.phase {
            Phase::Recording | Phase::Failed(_) => self.go(Phase::Idle, Action::Discard),
            _ => None,
        }
    }

    pub fn capture_started(&mut self) {
        if self.phase == Phase::Requesting {
            self.phase = Phase::Recording;
        }
    }

    pub fn capture_failed(&mut self, failure: Failure) {
        if matches!(self.phase, Phase::Requesting | Phase::Recording) {
            self.phase = Phase::Failed(failure);
        }
    }

    /// The engine's answer. Returns the text to place in the composer, which
    /// is never empty and never invented.
    pub fn transcribed(&mut self, transcript: &str) -> Option<String> {
        if self.phase != Phase::Transcribing {
            return None;
        }
        let text = transcript.trim();
        if text.is_empty() {
            self.phase = Phase::Failed(Failure::NoSpeech);
            None
        } else {
            self.phase = Phase::Idle;
            Some(text.to_owned())
        }
    }

    pub fn transcription_failed(&mut self, failure: Failure) {
        if self.phase == Phase::Transcribing {
            self.phase = Phase::Failed(failure);
        }
    }

    fn go(&mut self, phase: Phase, action: Action) -> Option<Action> {
        self.phase = phase;
        Some(action)
    }

    pub fn button_label(&self) -> &'static str {
        if self.is_recording() {
            STOP_LABEL
        } else {
            TALK_LABEL
        }
    }

    /// The status line, `None` when there is nothing to say.
    pub fn status(&self) -> Option<String> {
        Some(match &self.phase {
            Phase::Idle => return None,
            Phase::Requesting => "Waiting for microphone access…".into(),
            Phase::Recording => {
                "Recording — press Stop to transcribe or Dismiss to discard.".into()
            }
            Phase::Transcribing => "Transcribing…".into(),
            Phase::Failed(failure) => failure.message(),
        })
    }

    pub fn retry_label(&self) -> Option<&'static str> {
        matches!(self.phase, Phase::Failed(_)).then_some("Try again")
    }
}

/// Insert a transcript into the draft: appended after existing text so a
/// correction is a normal edit, never a replacement of what was typed.
pub fn merge_transcript(draft: &str, transcript: &str) -> String {
    let transcript = transcript.trim();
    if draft.trim().is_empty() {
        transcript.to_owned()
    } else {
        format!("{} {transcript}", draft.trim_end())
    }
}

fn patterns() -> &'static [(Regex, &'static str)] {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let p = |re: &str, with| (Regex::new(re).expect("valid pattern"), with);
        vec![
            p(r"https?://\S+", "a link"),
            p(r"(?i)\bbearer\s+\S+", "a redacted value"),
            p(
                r"\b(?:sk|pk|ghp|gho|ghs|glpat|xox[abp]|AKIA)[-_A-Za-z0-9]{12,}",
                "a redacted value",
            ),
            p(
                r"(?i)\b(?:token|secret|password|api[_-]?key)\s*[:=]\s*\S+",
                "a redacted value",
            ),
            // Internal ids: a short prefix, `_`, then an opaque suffix.
            p(r"\b[a-z]{2,12}_[a-z0-9]*\d[a-z0-9_]{5,}\b", ""),
            p(r"\b[0-9a-f]{7,40}\b", ""),
            // Anything long and opaque.
            p(r"\b[A-Za-z0-9+/_=-]{28,}\b", "a redacted value"),
        ]
    })
}

fn flatten(blocks: &[Block], out: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Heading { spans, .. } | Block::Paragraph(spans) => {
                out.push(markdown::plain(spans))
            }
            Block::Code { .. } => out.push("A code block is on screen.".into()),
            Block::Quote(inner) => flatten(inner, out),
            Block::List { items, .. } => items.iter().for_each(|item| flatten(item, out)),
            Block::Table { .. } => out.push("A table is on screen.".into()),
            Block::Rule => {}
        }
    }
}

/// What may be spoken for an agent reply: prose only. Code and tables are
/// left to the screen; URLs, internal ids and anything that looks like a
/// secret are never read out. `None` when nothing speakable remains.
pub fn speakable(reply: &str) -> Option<String> {
    let mut parts = Vec::new();
    flatten(&markdown::parse(reply), &mut parts);
    let mut text = parts.join(". ");
    for (pattern, with) in patterns() {
        text = pattern.replace_all(&text, *with).into_owned();
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (text.chars().any(char::is_alphanumeric)).then_some(text)
}

/// The newest finished agent message: its key and text. A reply is only
/// final once no turn is running, so a half-written one is never spoken.
pub fn latest_reply(entries: &[ChatEntry], turn_running: bool) -> Option<(&str, &str)> {
    if turn_running {
        return None;
    }
    entries
        .iter()
        .rev()
        .find(|entry| entry.role == ChatRole::Agent && entry.kind == ChatEntryKind::Text)
        .and_then(|entry| Some((entry.key.as_str(), entry.text.as_deref()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording() -> Voice {
        let mut voice = Voice::default();
        assert_eq!(voice.press(), Some(Action::StartCapture));
        voice.capture_started();
        voice
    }

    #[test]
    fn press_to_talk_records_then_transcribes_into_text() {
        let mut voice = recording();
        assert!(voice.is_recording());
        assert_eq!(voice.button_label(), STOP_LABEL);
        assert_eq!(voice.press(), Some(Action::StopAndTranscribe));
        assert_eq!(voice.status().as_deref(), Some("Transcribing…"));
        assert_eq!(
            voice.transcribed("  how is billing?  ").as_deref(),
            Some("how is billing?")
        );
        assert_eq!(voice.phase(), &Phase::Idle);
        assert_eq!(voice.status(), None);
    }

    #[test]
    fn nothing_is_recording_outside_the_recording_phase() {
        let mut voice = Voice::default();
        assert!(!voice.is_recording());
        voice.capture_started();
        assert!(!voice.is_recording(), "a stray start event does not record");
        voice.press();
        assert!(!voice.is_recording(), "still waiting for the OS");
        assert_eq!(voice.press(), None);
        voice.capture_started();
        assert!(voice.is_recording());
        voice.cancel();
        assert!(!voice.is_recording());
    }

    #[test]
    fn dismiss_discards_the_recording() {
        let mut voice = recording();
        assert_eq!(voice.cancel(), Some(Action::Discard));
        assert_eq!(voice.phase(), &Phase::Idle);
        assert_eq!(voice.cancel(), None);
    }

    #[test]
    fn a_denied_microphone_is_reported_and_retried_from_scratch() {
        let mut voice = Voice::default();
        voice.press();
        voice.capture_failed(Failure::PermissionDenied);
        assert!(voice.status().unwrap().contains("Microphone access is off"));
        assert_eq!(voice.retry_label(), Some("Try again"));
        assert_eq!(voice.press(), Some(Action::StartCapture));
    }

    #[test]
    fn a_failed_transcription_retries_the_same_audio_and_adds_no_text() {
        let mut voice = recording();
        voice.press();
        voice.transcription_failed(Failure::Transcription("exit 1".into()));
        assert!(voice.status().unwrap().contains("exit 1"));
        assert_eq!(voice.press(), Some(Action::Transcribe));
        assert_eq!(voice.transcribed("hello").as_deref(), Some("hello"));
    }

    #[test]
    fn dismissing_a_failure_discards_the_held_audio() {
        let mut voice = recording();
        voice.press();
        voice.transcription_failed(Failure::Transcription("x".into()));
        assert_eq!(voice.cancel(), Some(Action::Discard));
        assert_eq!(voice.phase(), &Phase::Idle);
    }

    #[test]
    fn an_empty_transcript_is_a_failure_not_an_empty_message() {
        let mut voice = recording();
        voice.press();
        assert_eq!(voice.transcribed("   "), None);
        assert_eq!(voice.phase(), &Phase::Failed(Failure::NoSpeech));
    }

    #[test]
    fn an_unsupported_engine_says_how_to_set_it_up() {
        assert!(Failure::Unsupported
            .message()
            .contains("AUTOPILOT_TRANSCRIBE_COMMAND"));
    }

    #[test]
    fn results_outside_transcribing_are_ignored() {
        let mut voice = Voice::default();
        assert_eq!(voice.transcribed("late result"), None);
        assert_eq!(voice.phase(), &Phase::Idle);
    }

    #[test]
    fn a_transcript_is_appended_to_the_draft() {
        assert_eq!(merge_transcript("", " hi "), "hi");
        assert_eq!(
            merge_transcript("Status of ", "billing"),
            "Status of billing"
        );
    }

    #[test]
    fn spoken_replies_skip_code_ids_links_and_secrets() {
        let reply = "Billing is **on track**. See ptask_84b3474923 and \
https://example.com/x?token=abc. Key sk-live12345678901234 and `ws_e70a80fb6e`.\n\n```rust\nfn main() {}\n```";
        let spoken = speakable(reply).unwrap();
        assert!(spoken.starts_with("Billing is on track."));
        for leaked in [
            "ptask_",
            "84b3474923",
            "example.com",
            "sk-live",
            "ws_e70",
            "fn main",
        ] {
            assert!(!spoken.contains(leaked), "{leaked} in {spoken}");
        }
        assert!(spoken.contains("A code block is on screen."));
    }

    #[test]
    fn a_reply_with_nothing_speakable_is_silent() {
        assert_eq!(speakable("ptask_84b3474923"), None);
        assert_eq!(speakable("---"), None);
    }

    #[test]
    fn only_a_finished_agent_message_is_a_reply() {
        let entry = |key: &str, role, text: &str| ChatEntry {
            key: key.into(),
            role,
            text: Some(text.into()),
            ..ChatEntry::default()
        };
        let entries = [
            entry("a", ChatRole::Agent, "first"),
            entry("b", ChatRole::Agent, "second"),
            entry("c", ChatRole::User, "question"),
        ];
        assert_eq!(latest_reply(&entries, false), Some(("b", "second")));
        assert_eq!(latest_reply(&entries, true), None);
        assert_eq!(latest_reply(&entries[2..], false), None);
    }
}
