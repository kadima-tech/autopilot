//! Voice mode: the app listens for a wake phrase, takes a spoken command,
//! sends its text to the voice agent, reads the reply aloud and follows the
//! agent around the app.
//!
//! [`Voice`] is a pure state machine. The platform layer reports what
//! happened (with the time it happened) and carries out the [`Action`]s it
//! gets back; nothing here opens a microphone, a socket or a speaker.
//!
//! ```text
//! Off ─ turn_on ─▶ Waiting ─ wake ─▶ Listening ─ utterance ─▶ Thinking ─ reply ─▶ Speaking
//!                     ▲                 │  ▲                      │                  │
//!                     └── 15 s quiet ───┘  └──── 15 s follow-up ──┴──── spoken ──────┘
//! ```

pub mod command;
pub mod models;
pub mod say;
pub mod settings;
pub mod target;
pub mod view;

pub use autopilot_contracts::views::{InstallJevView, JevKeySource};
pub use autopilot_contracts::voice::{
    VoiceOrigin as Origin, VoiceRoute, VoiceTarget, VoiceTargetKind as TargetKind, VoiceVia,
    VoiceView,
};
pub use settings::{SttEngine, SttProvider, VoiceSettings};
pub use target::VoiceEvent;

use crate::chat::{ChatEntry, ChatEntryKind, ChatRole};
use crate::markdown::{self, Block};
use crate::present::Tone;
use regex::Regex;
use std::collections::VecDeque;
use std::sync::OnceLock;

pub const WAKE_PHRASE: &str = "Hey Autopilot";
/// The voice conversation: chat `{ surface: "supervisor", id: "voice" }`.
pub const CHAT_ID: &str = "voice";
/// Milliseconds on whatever clock the platform layer reads.
pub type Millis = u64;
/// How long the app listens without hearing speech, after the wake phrase and
/// after it finishes a reply.
pub const LISTEN_WINDOW: Millis = 15_000;
/// A sent command with no reply by now is given up on.
pub const REPLY_TIMEOUT: Millis = 120_000;
/// Spoken when the agent's turn fails or is cancelled: such a turn has no
/// final message of its own.
pub const FAILED_LINE: &str = "Sorry, I could not finish that.";

/// Why one exchange produced no text. The mode itself stays on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// macOS refused microphone access.
    PermissionDenied,
    /// No input device, or capture could not start.
    NoMicrophone(String),
    /// macOS refused speech recognition.
    SpeechAccessDenied,
    /// Dictation is switched off in System Settings; Apple's recogniser
    /// refuses to run without it.
    DictationOff,
    /// Apple's recogniser cannot run here for another reason; the text says
    /// which and what to do.
    DictationUnavailable(String),
    /// The offline speech model is not on this Mac.
    ModelMissing,
    /// The chosen speech-to-text engine is not ready; the text says what to do.
    NotSetUp(String),
    /// The engine ran and failed.
    Transcription(String),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Failure::PermissionDenied => Unavailable::PermissionDenied.reason(),
            Failure::NoMicrophone(why) => Unavailable::NoMicrophone(why.clone()).reason(),
            Failure::SpeechAccessDenied => "Speech recognition access is off. Allow Autopilot under System Settings › Privacy & Security › Speech Recognition, or choose the offline model in Voice settings.".into(),
            Failure::DictationOff => "macOS Dictation is off. Turn it on in System Settings › Keyboard › Dictation, or choose the offline model in Voice settings.".into(),
            Failure::ModelMissing => "The offline speech model is not on this Mac. Retry to download it, or choose another engine in Voice settings.".into(),
            Failure::DictationUnavailable(why) | Failure::NotSetUp(why) => why.clone(),
            Failure::Transcription(why) => format!("Speech to text failed: {why}"),
        }
    }

    /// What the popover offers to do about it.
    pub fn remedy(&self) -> Option<Remedy> {
        match self {
            Failure::SpeechAccessDenied
            | Failure::DictationOff
            | Failure::DictationUnavailable(_) => Some(Remedy::UseOfflineModel),
            Failure::ModelMissing => Some(Remedy::Retry),
            _ => None,
        }
    }
}

/// A fix the app can carry out itself, offered as a button beside the
/// problem. It is never taken without the press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remedy {
    /// Switch speech to text to the offline model.
    UseOfflineModel,
    /// Download the missing models and start again.
    Retry,
}

impl Remedy {
    pub fn label(self) -> &'static str {
        match self {
            Remedy::UseOfflineModel => "Use the offline model",
            Remedy::Retry => "Retry",
        }
    }
}

/// Why voice mode cannot run at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    NoMicrophone(String),
    PermissionDenied,
    /// The mode was on last time, but the models are gone.
    ModelsMissing,
    Downloading {
        percent: u8,
    },
    DownloadFailed(String),
    EngineFailed(String),
}

impl Unavailable {
    /// The status bar's words.
    pub fn label(&self) -> String {
        match self {
            Unavailable::NoMicrophone(_) => "No microphone".into(),
            Unavailable::PermissionDenied => "Microphone access is off".into(),
            Unavailable::ModelsMissing => "Voice models are missing".into(),
            Unavailable::Downloading { percent } => {
                format!("Downloading voice models · {percent}%")
            }
            Unavailable::DownloadFailed(_) => "Voice models did not download".into(),
            Unavailable::EngineFailed(_) => "Voice is unavailable".into(),
        }
    }

    pub fn reason(&self) -> String {
        match self {
            Unavailable::NoMicrophone(why) => format!("The microphone could not start: {why}"),
            Unavailable::PermissionDenied => "macOS is not letting Autopilot use the microphone.".into(),
            Unavailable::ModelsMissing => "Voice mode is on, but not every model it needs is on this Mac.".into(),
            Unavailable::Downloading { .. } => "The voice models are downloading from the sherpa-onnx releases on GitHub. Nothing about you is sent.".into(),
            Unavailable::DownloadFailed(why) => format!("The voice models could not be downloaded: {why}"),
            Unavailable::EngineFailed(why) => format!("The wake-phrase engine could not start: {why}"),
        }
    }

    /// What the user can do about it.
    pub fn fix(&self) -> &'static str {
        match self {
            Unavailable::NoMicrophone(_) => "Connect or choose an input device in System Settings › Sound, then turn voice mode on again.",
            Unavailable::PermissionDenied => "Allow Autopilot under System Settings › Privacy & Security › Microphone, then turn voice mode on again.",
            Unavailable::ModelsMissing => "Retry to download them. Voice settings lists each one and its size.",
            Unavailable::Downloading { .. } => "Voice mode starts by itself when the download finishes.",
            Unavailable::DownloadFailed(_) => "Check the connection, then retry.",
            Unavailable::EngineFailed(_) => "Remove the voice models in Voice settings and turn voice mode on again to fetch a fresh copy.",
        }
    }

    pub fn remedy(&self) -> Option<Remedy> {
        matches!(
            self,
            Unavailable::ModelsMissing | Unavailable::DownloadFailed(_)
        )
        .then_some(Remedy::Retry)
    }
}

impl From<Failure> for Unavailable {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::PermissionDenied => Unavailable::PermissionDenied,
            Failure::NoMicrophone(why) => Unavailable::NoMicrophone(why),
            other => Unavailable::EngineFailed(other.message()),
        }
    }
}

/// Where a sent command is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Thinking {
    /// The clip is with the speech-to-text engine. `resume` is the listening
    /// deadline to go back to when it hears no words.
    Transcribing { id: u64, resume: Millis },
    /// The text is with the agent. `interjection` is something said meanwhile
    /// that is being checked for "stop".
    Sent {
        since: Millis,
        interjection: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Off,
    Unavailable(Unavailable),
    /// Only the wake phrase is listened for.
    Waiting,
    /// Capturing a command. `speaking` holds the deadline off while the user
    /// is mid-sentence.
    Listening {
        deadline: Millis,
        speaking: bool,
    },
    Thinking(Thinking),
    /// A reply is being read aloud; capture is paused so the app does not
    /// hear itself.
    Speaking {
        id: u64,
    },
}

impl State {
    /// The status bar's words. State is never shown by colour alone.
    pub fn label(&self) -> String {
        match self {
            State::Off => "Voice off".into(),
            State::Unavailable(why) => why.label(),
            State::Waiting => format!("Listening for “{WAKE_PHRASE}”"),
            State::Listening { .. } => "Listening…".into(),
            State::Thinking(_) => "Thinking…".into(),
            State::Speaking { .. } => "Speaking…".into(),
        }
    }

    pub fn tone(&self) -> Tone {
        match self {
            State::Off | State::Unavailable(Unavailable::Downloading { .. }) => Tone::Faint,
            State::Unavailable(_) => Tone::Amber,
            State::Waiting => Tone::Green,
            State::Listening { .. } | State::Thinking(_) | State::Speaking { .. } => Tone::Accent,
        }
    }

    /// The mode is on, whether or not it can run right now.
    pub fn is_on(&self) -> bool {
        !matches!(self, State::Off)
    }

    /// A command, its reply or its follow-up window is in progress.
    pub fn in_exchange(&self) -> bool {
        matches!(
            self,
            State::Listening { .. } | State::Thinking(_) | State::Speaking { .. }
        )
    }
}

/// What the platform layer must do next, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Download the models, then report `models_ready` or `download_failed`.
    FetchModels,
    /// Open the microphone and listen for the wake phrase.
    StartWake,
    /// Close the microphone.
    StopWake,
    /// Start buffering a command. After the wake phrase the buffer begins a
    /// moment earlier, because the phrase is recognised after it ends.
    StartCapture {
        after_wake: bool,
    },
    /// Stop buffering and throw the audio away.
    StopCapture,
    /// Hand what was buffered to speech to text; answer with `transcribed`.
    Transcribe {
        id: u64,
    },
    Send {
        text: String,
        about: Option<VoiceTarget>,
    },
    /// Ask the agent to stop its turn.
    StopTurn,
    /// Read `text` aloud; answer with `speech_finished(id)`.
    Speak {
        id: u64,
        text: String,
    },
    StopSpeaking,
    Navigate(VoiceTarget),
}

/// A question the system wants to ask, and what it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Prompt {
    question: String,
    target: VoiceTarget,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Voice {
    state: State,
    /// System questions waiting for the current exchange to end.
    queue: VecDeque<Prompt>,
    /// What the system's question was about; sent with the user's answer.
    about: Option<VoiceTarget>,
    next_id: u64,
    /// The last command heard, for the status bar's popover.
    pub heard: Option<String>,
    /// The last reply, as the agent wrote it.
    pub reply: Option<String>,
    /// Which tier gave the last reply and how long it took, when the server said.
    pub answered: Option<VoiceVia>,
    /// Why the command being answered went to the agent, once the server says.
    pub route: Option<VoiceRoute>,
    /// Why the last exchange ended without a reply.
    pub problem: Option<String>,
    /// What the popover offers to do about `problem`.
    pub remedy: Option<Remedy>,
}

impl Voice {
    pub fn state(&self) -> &State {
        &self.state
    }

    fn failed(&mut self, problem: String, remedy: Option<Remedy>) {
        self.problem = Some(problem);
        self.remedy = remedy;
    }

    /// The problem is dealt with; stop showing it.
    pub fn dismiss_problem(&mut self) {
        self.problem = None;
        self.remedy = None;
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// The user turned the mode on (or retried). Missing models are fetched.
    pub fn turn_on(&mut self, models_present: bool) -> Vec<Action> {
        let startable = match &self.state {
            State::Off => true,
            State::Unavailable(why) => !matches!(why, Unavailable::Downloading { .. }),
            _ => false,
        };
        if !startable {
            return Vec::new();
        }
        self.dismiss_problem();
        if models_present {
            self.state = State::Waiting;
            vec![Action::StartWake]
        } else {
            self.state = State::Unavailable(Unavailable::Downloading { percent: 0 });
            vec![Action::FetchModels]
        }
    }

    /// The mode was on when the app last quit. Nothing is downloaded at
    /// launch: that only ever follows the user turning the mode on.
    pub fn restore(&mut self, models_present: bool) -> Vec<Action> {
        if models_present {
            self.turn_on(true)
        } else {
            self.state = State::Unavailable(Unavailable::ModelsMissing);
            Vec::new()
        }
    }

    pub fn turn_off(&mut self) -> Vec<Action> {
        if self.state == State::Off {
            return Vec::new();
        }
        let actions = self.halt();
        self.state = State::Off;
        self.queue.clear();
        self.about = None;
        actions
    }

    /// Everything to stop for the state being left.
    fn halt(&self) -> Vec<Action> {
        match &self.state {
            State::Off | State::Unavailable(_) => Vec::new(),
            State::Waiting => vec![Action::StopWake],
            State::Speaking { .. } => vec![Action::StopSpeaking, Action::StopWake],
            State::Listening { .. } | State::Thinking(_) => {
                vec![Action::StopCapture, Action::StopWake]
            }
        }
    }

    pub fn download_progress(&mut self, percent: u8) {
        if let State::Unavailable(Unavailable::Downloading { percent: shown }) = &mut self.state {
            *shown = percent.min(100);
        }
    }

    pub fn models_ready(&mut self) -> Vec<Action> {
        if !matches!(
            self.state,
            State::Unavailable(Unavailable::Downloading { .. })
        ) {
            return Vec::new();
        }
        self.state = State::Waiting;
        vec![Action::StartWake]
    }

    pub fn download_failed(&mut self, why: impl Into<String>) {
        if matches!(
            self.state,
            State::Unavailable(Unavailable::Downloading { .. })
        ) {
            self.state = State::Unavailable(Unavailable::DownloadFailed(why.into()));
        }
    }

    /// The microphone or the wake-phrase engine stopped working.
    pub fn engine_failed(&mut self, why: Unavailable) -> Vec<Action> {
        if !self.state.is_on() {
            return Vec::new();
        }
        let actions = self.halt();
        self.state = State::Unavailable(why);
        self.queue.clear();
        self.about = None;
        actions
    }

    /// The wake phrase was heard. It starts a command from anywhere, and
    /// interrupts whatever the app was doing for the last one.
    pub fn wake(&mut self, now: Millis) -> Vec<Action> {
        let mut actions = match &self.state {
            State::Off | State::Unavailable(_) => return Vec::new(),
            State::Waiting | State::Listening { .. } => Vec::new(),
            State::Thinking(Thinking::Transcribing { .. }) => Vec::new(),
            State::Thinking(Thinking::Sent { .. }) => vec![Action::StopTurn],
            State::Speaking { .. } => vec![Action::StopSpeaking],
        };
        self.state = State::Listening {
            deadline: now + LISTEN_WINDOW,
            speaking: false,
        };
        actions.push(Action::StartCapture { after_wake: true });
        actions
    }

    pub fn speech_started(&mut self) {
        if let State::Listening { speaking, .. } = &mut self.state {
            *speaking = true;
        }
    }

    /// The speaker paused long enough to count as finished.
    pub fn utterance_ended(&mut self) -> Vec<Action> {
        match self.state.clone() {
            State::Listening { deadline, .. } => {
                let id = self.id();
                self.state = State::Thinking(Thinking::Transcribing {
                    id,
                    resume: deadline,
                });
                vec![Action::Transcribe { id }]
            }
            State::Thinking(Thinking::Sent { since, .. }) => {
                let id = self.id();
                self.state = State::Thinking(Thinking::Sent {
                    since,
                    interjection: Some(id),
                });
                vec![
                    Action::Transcribe { id },
                    Action::StartCapture { after_wake: false },
                ]
            }
            _ => Vec::new(),
        }
    }

    /// Speech to text answered request `id`. Late answers are ignored.
    pub fn transcribed(&mut self, id: u64, transcript: &str, now: Millis) -> Vec<Action> {
        let text = strip_wake_phrase(transcript);
        match self.state.clone() {
            State::Thinking(Thinking::Transcribing { id: wanted, resume }) if wanted == id => {
                if text.is_empty() {
                    return self.resume_listening(resume, now);
                }
                if is_stop(&text) {
                    return self.idle();
                }
                self.heard = Some(text.clone());
                self.route = None;
                self.dismiss_problem();
                self.state = State::Thinking(Thinking::Sent {
                    since: now,
                    interjection: None,
                });
                vec![
                    Action::Send {
                        text,
                        about: self.about.take(),
                    },
                    Action::StartCapture { after_wake: false },
                ]
            }
            State::Thinking(Thinking::Sent {
                since,
                interjection: Some(wanted),
            }) if wanted == id => {
                if is_stop(&text) {
                    let mut actions = vec![Action::StopTurn, Action::StopCapture];
                    actions.extend(self.idle());
                    return actions;
                }
                self.state = State::Thinking(Thinking::Sent {
                    since,
                    interjection: None,
                });
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub fn transcription_failed(&mut self, id: u64, failure: Failure) -> Vec<Action> {
        match self.state.clone() {
            State::Thinking(Thinking::Transcribing { id: wanted, .. }) if wanted == id => {
                self.failed(failure.message(), failure.remedy());
                self.idle()
            }
            State::Thinking(Thinking::Sent {
                since,
                interjection: Some(wanted),
            }) if wanted == id => {
                self.state = State::Thinking(Thinking::Sent {
                    since,
                    interjection: None,
                });
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Nothing but noise: keep the window that was open, if any of it is left.
    fn resume_listening(&mut self, deadline: Millis, now: Millis) -> Vec<Action> {
        if now >= deadline {
            return self.idle();
        }
        self.state = State::Listening {
            deadline,
            speaking: false,
        };
        vec![Action::StartCapture { after_wake: false }]
    }

    pub fn send_failed(&mut self, why: impl Into<String>) -> Vec<Action> {
        if !matches!(self.state, State::Thinking(Thinking::Sent { .. })) {
            return Vec::new();
        }
        self.failed(format!("The command was not sent: {}", why.into()), None);
        let mut actions = vec![Action::StopCapture];
        actions.extend(self.idle());
        actions
    }

    /// The agent's finished message. Outside an exchange it is a replay of
    /// something old, and is not spoken.
    pub fn reply(&mut self, text: &str, via: Option<VoiceVia>, now: Millis) -> Vec<Action> {
        let expected = matches!(
            self.state,
            State::Thinking(Thinking::Sent { .. })
                | State::Listening {
                    speaking: false,
                    ..
                }
        );
        if !expected {
            return Vec::new();
        }
        self.route = None;
        self.dismiss_problem();
        // The server's answer to "yeah, gotcha": nothing to say, and no follow-up to wait for.
        if text.trim().is_empty() {
            let mut actions = vec![Action::StopCapture];
            actions.extend(self.idle());
            return actions;
        }
        self.reply = Some(text.to_owned());
        self.answered = via;
        match speakable(text) {
            Some(spoken) => {
                let mut actions = vec![Action::StopCapture];
                actions.extend(self.speak(spoken));
                actions
            }
            None => self.follow_up(now),
        }
    }

    fn speak(&mut self, text: String) -> Vec<Action> {
        let id = self.id();
        self.state = State::Speaking { id };
        vec![Action::Speak { id, text }]
    }

    /// The window after a reply, in which a follow-up needs no wake phrase.
    fn follow_up(&mut self, now: Millis) -> Vec<Action> {
        self.state = State::Listening {
            deadline: now + LISTEN_WINDOW,
            speaking: false,
        };
        vec![Action::StartCapture { after_wake: false }]
    }

    /// The agent's turn failed or was cancelled, so no message is coming.
    /// A short line says so, and the follow-up window opens after it.
    pub fn turn_failed(&mut self, why: impl Into<String>) -> Vec<Action> {
        if !matches!(self.state, State::Thinking(Thinking::Sent { .. })) {
            return Vec::new();
        }
        self.failed(why.into(), None);
        let mut actions = vec![Action::StopCapture];
        actions.extend(self.speak(FAILED_LINE.to_owned()));
        actions
    }

    /// The server said the command went to the agent, and why. Kept only
    /// while that command is being answered.
    pub fn routed(&mut self, route: VoiceRoute) {
        if matches!(self.state, State::Thinking(Thinking::Sent { .. })) {
            self.route = Some(route);
        }
    }

    /// The agent pointed at something. Followed only during an exchange, so
    /// a replayed event never moves the app.
    pub fn focus(&self, target: VoiceTarget) -> Vec<Action> {
        if self.state.in_exchange() {
            vec![Action::Navigate(target)]
        } else {
            Vec::new()
        }
    }

    /// The reply `id` finished playing (or its voice failed to start).
    pub fn speech_finished(&mut self, id: u64, now: Millis) -> Vec<Action> {
        if self.state != (State::Speaking { id }) {
            return Vec::new();
        }
        self.follow_up(now)
    }

    /// The system starts an exchange: show `target`, ask `question`, listen.
    /// It never interrupts: during an exchange it waits its turn.
    pub fn prompt(&mut self, question: &str, target: VoiceTarget) -> Vec<Action> {
        let prompt = Prompt {
            question: question.trim().to_owned(),
            target,
        };
        match self.state {
            State::Off | State::Unavailable(_) => Vec::new(),
            State::Waiting => self.ask(prompt),
            _ => {
                self.queue.push_back(prompt);
                Vec::new()
            }
        }
    }

    fn ask(&mut self, prompt: Prompt) -> Vec<Action> {
        self.reply = Some(prompt.question.clone());
        self.about = Some(prompt.target.clone());
        let spoken = speakable(&prompt.question).unwrap_or(prompt.question);
        let mut actions = vec![Action::Navigate(prompt.target)];
        actions.extend(self.speak(spoken));
        actions
    }

    /// The exchange is over: the next queued question, or back to the wake
    /// phrase.
    fn idle(&mut self) -> Vec<Action> {
        self.about = None;
        match self.queue.pop_front() {
            Some(prompt) => self.ask(prompt),
            None => {
                self.state = State::Waiting;
                Vec::new()
            }
        }
    }

    /// Time passed. Call it a few times a second while the mode is on.
    pub fn tick(&mut self, now: Millis) -> Vec<Action> {
        match self.state {
            State::Listening {
                deadline,
                speaking: false,
            } if now >= deadline => {
                let mut actions = vec![Action::StopCapture];
                actions.extend(self.idle());
                actions
            }
            State::Thinking(Thinking::Sent { since, .. }) if now >= since + REPLY_TIMEOUT => {
                self.failed("No reply arrived.".into(), None);
                let mut actions = vec![Action::StopCapture];
                actions.extend(self.idle());
                actions
            }
            _ => Vec::new(),
        }
    }
}

fn spoken_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// "Stop", "cancel" and their like, said as the whole utterance.
pub fn is_stop(transcript: &str) -> bool {
    matches!(
        spoken_words(transcript).join(" ").as_str(),
        "stop"
            | "stop it"
            | "stop that"
            | "stop listening"
            | "cancel"
            | "cancel it"
            | "cancel that"
            | "never mind"
            | "nevermind"
    )
}

/// The command without a leading wake phrase or the tail of one: capture
/// starts a moment before the phrase was recognised, so its end can be on
/// the clip.
pub fn strip_wake_phrase(transcript: &str) -> String {
    let mut rest = transcript.trim();
    for _ in 0..3 {
        let word_end = rest
            .find(|c: char| !c.is_alphanumeric())
            .unwrap_or(rest.len());
        let word = rest[..word_end].to_lowercase();
        if !matches!(
            word.as_str(),
            "hey" | "autopilot" | "auto" | "pilot" | "otto"
        ) {
            break;
        }
        rest = rest[word_end..].trim_start_matches(|c: char| !c.is_alphanumeric());
    }
    rest.to_owned()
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

    fn target(kind: TargetKind) -> VoiceTarget {
        VoiceTarget {
            project_id: Some("proj_1".into()),
            ..VoiceTarget::of(kind)
        }
    }

    fn waiting() -> Voice {
        let mut voice = Voice::default();
        assert_eq!(voice.turn_on(true), [Action::StartWake]);
        assert_eq!(voice.state(), &State::Waiting);
        voice
    }

    /// Woken at `at`, with the command captured and handed to speech to text.
    fn transcribing(at: Millis) -> (Voice, u64) {
        let mut voice = waiting();
        voice.wake(at);
        voice.speech_started();
        let actions = voice.utterance_ended();
        let [Action::Transcribe { id }] = actions[..] else {
            panic!("expected a transcription, got {actions:?}");
        };
        (voice, id)
    }

    /// A command sent at `at`, waiting for the agent.
    fn sent(at: Millis) -> Voice {
        let (mut voice, id) = transcribing(at);
        voice.transcribed(id, "what is blocked?", at);
        assert!(matches!(
            voice.state(),
            State::Thinking(Thinking::Sent { .. })
        ));
        voice
    }

    fn speaking(at: Millis) -> (Voice, u64) {
        let mut voice = sent(at);
        let actions = voice.reply("Two tasks are blocked.", None, at);
        let [Action::StopCapture, Action::Speak { id, .. }] = actions[..] else {
            panic!("expected speech, got {actions:?}");
        };
        (voice, id)
    }

    #[test]
    fn the_wake_phrase_opens_a_fifteen_second_window() {
        let mut voice = waiting();
        assert_eq!(
            voice.wake(1_000),
            [Action::StartCapture { after_wake: true }]
        );
        assert_eq!(
            voice.state(),
            &State::Listening {
                deadline: 16_000,
                speaking: false
            }
        );
        assert_eq!(voice.tick(15_999), []);
        assert_eq!(voice.tick(16_000), [Action::StopCapture]);
        assert_eq!(voice.state(), &State::Waiting);
    }

    #[test]
    fn speech_holds_the_window_open_until_the_utterance_ends() {
        let mut voice = waiting();
        voice.wake(0);
        voice.speech_started();
        assert_eq!(voice.tick(60_000), [], "mid-sentence is never cut off");
        assert!(matches!(
            voice.utterance_ended()[..],
            [Action::Transcribe { .. }]
        ));
        assert_eq!(voice.state().label(), "Thinking…");
    }

    #[test]
    fn a_command_is_transcribed_sent_spoken_and_followed_by_a_second_window() {
        let (mut voice, id) = transcribing(0);
        assert_eq!(
            voice.transcribed(id, "  Hey Autopilot, what is blocked?  ", 2_000),
            [
                Action::Send {
                    text: "what is blocked?".into(),
                    about: None
                },
                Action::StartCapture { after_wake: false },
            ]
        );
        assert_eq!(voice.heard.as_deref(), Some("what is blocked?"));

        let actions = voice.reply(
            "**Two** tasks are blocked: `ptask_84b3474923`.",
            None,
            5_000,
        );
        let [Action::StopCapture, Action::Speak { id: speech, text }] = &actions[..] else {
            panic!("expected speech, got {actions:?}");
        };
        assert_eq!(text, "Two tasks are blocked: .");
        assert_eq!(voice.state(), &State::Speaking { id: *speech });
        assert_eq!(
            voice.reply.as_deref(),
            Some("**Two** tasks are blocked: `ptask_84b3474923`.")
        );

        assert_eq!(
            voice.speech_finished(*speech, 9_000),
            [Action::StartCapture { after_wake: false }]
        );
        assert_eq!(
            voice.state(),
            &State::Listening {
                deadline: 24_000,
                speaking: false
            }
        );
        assert_eq!(voice.tick(23_999), []);
        assert_eq!(voice.tick(24_000), [Action::StopCapture]);
        assert_eq!(voice.state(), &State::Waiting);
    }

    #[test]
    fn a_follow_up_needs_no_wake_phrase() {
        let (mut voice, speech) = speaking(0);
        voice.speech_finished(speech, 1_000);
        voice.speech_started();
        let actions = voice.utterance_ended();
        let [Action::Transcribe { id }] = actions[..] else {
            panic!("expected a transcription, got {actions:?}");
        };
        let actions = voice.transcribed(id, "open the first one", 3_000);
        assert!(matches!(&actions[0], Action::Send { text, .. } if text == "open the first one"));
    }

    #[test]
    fn capture_is_paused_while_the_app_speaks() {
        let (mut voice, _) = speaking(0);
        voice.speech_started();
        assert_eq!(
            voice.utterance_ended(),
            [],
            "its own voice is not a command"
        );
        assert_eq!(voice.tick(1_000_000), [], "speech has no deadline");
    }

    #[test]
    fn the_wake_phrase_barges_in_on_a_reply() {
        let (mut voice, speech) = speaking(0);
        assert_eq!(
            voice.wake(2_000),
            [
                Action::StopSpeaking,
                Action::StartCapture { after_wake: true }
            ]
        );
        assert_eq!(
            voice.state(),
            &State::Listening {
                deadline: 17_000,
                speaking: false
            }
        );
        assert_eq!(
            voice.speech_finished(speech, 2_100),
            [],
            "the stopped voice ending does not restart the window"
        );
        assert_eq!(
            voice.state(),
            &State::Listening {
                deadline: 17_000,
                speaking: false
            }
        );
    }

    #[test]
    fn the_wake_phrase_interrupts_a_running_turn() {
        let mut voice = sent(0);
        assert_eq!(
            voice.wake(4_000),
            [Action::StopTurn, Action::StartCapture { after_wake: true }]
        );
        assert!(matches!(voice.state(), State::Listening { .. }));
        assert_eq!(
            voice.reply("too late", None, 4_500).len(),
            2,
            "a reply in the new window is still spoken"
        );
    }

    #[test]
    fn a_late_transcript_from_an_interrupted_command_is_dropped() {
        let (mut voice, old) = transcribing(0);
        voice.wake(1_000);
        assert_eq!(voice.transcribed(old, "delete everything", 1_500), []);
        assert!(matches!(voice.state(), State::Listening { .. }));
        assert_eq!(voice.heard, None);
    }

    #[test]
    fn stop_and_cancel_end_a_command_without_sending_it() {
        for word in [
            "Stop.",
            "cancel",
            "Never mind",
            "Hey Autopilot, cancel that",
        ] {
            let (mut voice, id) = transcribing(0);
            assert_eq!(voice.transcribed(id, word, 1_000), [], "{word}");
            assert_eq!(voice.state(), &State::Waiting, "{word}");
            assert_eq!(voice.heard, None);
        }
        assert!(!is_stop("stop the billing workstream"));
        assert!(!is_stop(""));
    }

    #[test]
    fn stop_said_while_thinking_stops_the_turn() {
        let mut voice = sent(0);
        let actions = voice.utterance_ended();
        let [Action::Transcribe { id }, Action::StartCapture { after_wake: false }] = actions[..]
        else {
            panic!("expected a check of what was said, got {actions:?}");
        };
        assert_eq!(
            voice.transcribed(id, "Stop", 3_000),
            [Action::StopTurn, Action::StopCapture]
        );
        assert_eq!(voice.state(), &State::Waiting);
    }

    #[test]
    fn other_talk_while_thinking_changes_nothing() {
        let mut voice = sent(0);
        let actions = voice.utterance_ended();
        let Action::Transcribe { id } = actions[0] else {
            panic!("{actions:?}");
        };
        assert_eq!(voice.transcribed(id, "pass me the salt", 3_000), []);
        assert!(matches!(
            voice.state(),
            State::Thinking(Thinking::Sent {
                interjection: None,
                ..
            })
        ));
        let actions = voice.utterance_ended();
        let Action::Transcribe { id } = actions[0] else {
            panic!("{actions:?}");
        };
        assert_eq!(
            voice.transcription_failed(id, Failure::Transcription("x".into())),
            []
        );
        assert_eq!(
            voice.problem, None,
            "a failed check is not the user's problem"
        );
        assert_eq!(voice.reply("Done.", None, 4_000).len(), 2);
    }

    #[test]
    fn noise_with_no_words_keeps_the_window_that_was_open() {
        let (mut voice, id) = transcribing(0);
        assert_eq!(
            voice.transcribed(id, "  ", 5_000),
            [Action::StartCapture { after_wake: false }]
        );
        assert_eq!(
            voice.state(),
            &State::Listening {
                deadline: 15_000,
                speaking: false
            },
            "noise does not extend the fifteen seconds"
        );
        voice.speech_started();
        let Action::Transcribe { id } = voice.utterance_ended()[0] else {
            panic!();
        };
        assert_eq!(voice.transcribed(id, "", 15_500), []);
        assert_eq!(voice.state(), &State::Waiting);
    }

    #[test]
    fn a_failed_transcription_says_why_and_returns_to_waiting() {
        let (mut voice, id) = transcribing(0);
        assert_eq!(
            voice.transcription_failed(id, Failure::Transcription("exit 1".into())),
            []
        );
        assert_eq!(voice.state(), &State::Waiting);
        assert!(voice.problem.as_deref().unwrap().contains("exit 1"));
        assert_eq!(voice.remedy, None);
    }

    #[test]
    fn dictation_being_off_leaves_the_wake_phrase_working_and_offers_the_offline_model() {
        let (mut voice, id) = transcribing(0);
        assert_eq!(voice.state().label(), "Thinking…");
        assert_eq!(voice.transcription_failed(id, Failure::DictationOff), []);
        assert_eq!(voice.state(), &State::Waiting, "not left thinking");
        assert!(voice
            .problem
            .as_deref()
            .unwrap()
            .starts_with("macOS Dictation is off."));
        assert_eq!(voice.remedy, Some(Remedy::UseOfflineModel));
        assert_eq!(voice.tick(1_000_000), [], "nothing is pending");

        assert_eq!(
            voice.wake(2_000),
            [Action::StartCapture { after_wake: true }],
            "the next wake phrase starts a command as usual"
        );
        voice.speech_started();
        let Action::Transcribe { id: next } = voice.utterance_ended()[0] else {
            panic!("expected a transcription");
        };
        assert_eq!(
            voice.transcription_failed(id, Failure::ModelMissing),
            [],
            "an answer for the older request changes nothing"
        );
        assert!(matches!(voice.state(), State::Thinking(_)));
        assert_eq!(voice.remedy, Some(Remedy::UseOfflineModel));
        voice.transcribed(next, "what needs me", 3_000);
        assert_eq!(
            (voice.problem.clone(), voice.remedy),
            (None, None),
            "a command that works clears it"
        );

        let (mut voice, id) = transcribing(0);
        voice.transcription_failed(id, Failure::ModelMissing);
        assert_eq!(voice.state(), &State::Waiting);
        assert_eq!(voice.remedy, Some(Remedy::Retry));
        voice.dismiss_problem();
        assert_eq!((voice.problem.clone(), voice.remedy), (None, None));
    }

    #[test]
    fn a_failed_transcription_moves_on_to_a_waiting_system_question() {
        let (mut voice, id) = transcribing(0);
        voice.prompt("Approve the deploy?", target(TargetKind::Approval));
        let actions = voice.transcription_failed(id, Failure::DictationOff);
        assert!(
            matches!(&actions[..], [Action::Navigate(_), Action::Speak { .. }]),
            "{actions:?}"
        );
        assert!(matches!(voice.state(), State::Speaking { .. }));
        assert_eq!(voice.remedy, Some(Remedy::UseOfflineModel));
    }

    #[test]
    fn a_refused_send_and_a_silent_agent_both_end_the_exchange() {
        let mut voice = sent(0);
        assert_eq!(voice.send_failed("offline"), [Action::StopCapture]);
        assert_eq!(voice.state(), &State::Waiting);
        assert!(voice.problem.as_deref().unwrap().contains("offline"));

        let mut voice = sent(1_000);
        assert_eq!(voice.tick(1_000 + REPLY_TIMEOUT - 1), []);
        assert_eq!(voice.tick(1_000 + REPLY_TIMEOUT), [Action::StopCapture]);
        assert_eq!(voice.state(), &State::Waiting);
        assert_eq!(voice.problem.as_deref(), Some("No reply arrived."));
    }

    #[test]
    fn a_failed_turn_says_so_and_an_unspeakable_reply_goes_straight_to_the_follow_up_window() {
        let mut voice = sent(0);
        let actions = voice.turn_failed("The agent stopped without a reply.");
        let [Action::StopCapture, Action::Speak { id, text }] = &actions[..] else {
            panic!("expected a spoken failure line, got {actions:?}");
        };
        assert_eq!(text, FAILED_LINE);
        assert_eq!(
            voice.problem.as_deref(),
            Some("The agent stopped without a reply.")
        );
        voice.speech_finished(*id, 2_000);
        assert_eq!(
            voice.state(),
            &State::Listening {
                deadline: 17_000,
                speaking: false
            }
        );
        let mut idle = waiting();
        assert_eq!(
            idle.turn_failed("a replayed failure"),
            [],
            "nothing was sent"
        );

        let mut voice = sent(0);
        assert_eq!(
            voice
                .reply("```\nfn main() {}\n```\nptask_84b3474923", None, 1_000)
                .len(),
            2,
            "the code block notice is still spoken"
        );
        let mut voice = sent(0);
        assert_eq!(
            voice.reply("ptask_84b3474923", None, 1_000),
            [Action::StartCapture { after_wake: false }]
        );
    }

    #[test]
    fn a_reply_outside_an_exchange_is_a_replay_and_stays_silent() {
        let mut voice = waiting();
        assert_eq!(voice.reply("old news", None, 0), []);
        assert_eq!(voice.answered, None);
        assert_eq!(voice.reply, None);
        assert_eq!(voice.focus(target(TargetKind::Board)), []);
        let mut off = Voice::default();
        assert_eq!(off.reply("old news", None, 0), []);
        assert_eq!(off.wake(0), []);
    }

    #[test]
    fn the_agent_moves_the_app_only_during_an_exchange() {
        let voice = sent(0);
        assert_eq!(
            voice.focus(target(TargetKind::Board)),
            [Action::Navigate(target(TargetKind::Board))]
        );
        let (voice, _) = speaking(0);
        assert_eq!(voice.focus(target(TargetKind::Task)).len(), 1);
    }

    #[test]
    fn the_system_asks_when_idle_and_its_target_travels_with_the_answer() {
        let mut voice = waiting();
        let about = target(TargetKind::Approval);
        let actions = voice.prompt("Approve the deploy?", about.clone());
        let [Action::Navigate(shown), Action::Speak { id, text }] = &actions[..] else {
            panic!("expected navigate then speak, got {actions:?}");
        };
        assert_eq!((shown, text.as_str()), (&about, "Approve the deploy?"));
        assert_eq!(voice.reply.as_deref(), Some("Approve the deploy?"));

        assert_eq!(
            voice.speech_finished(*id, 3_000),
            [Action::StartCapture { after_wake: false }]
        );
        assert_eq!(
            voice.state(),
            &State::Listening {
                deadline: 18_000,
                speaking: false
            }
        );
        voice.speech_started();
        let Action::Transcribe { id } = voice.utterance_ended()[0] else {
            panic!();
        };
        assert_eq!(
            voice.transcribed(id, "yes", 5_000)[0],
            Action::Send {
                text: "yes".into(),
                about: Some(about)
            }
        );
    }

    #[test]
    fn a_system_question_waits_for_the_exchange_to_end_and_never_interrupts() {
        let mut voice = sent(0);
        assert_eq!(voice.prompt("First?", target(TargetKind::Task)), []);
        assert_eq!(voice.prompt("Second?", target(TargetKind::Board)), []);
        assert!(
            matches!(voice.state(), State::Thinking(_)),
            "not interrupted"
        );

        let actions = voice.reply("Done.", None, 1_000);
        let Action::Speak { id, .. } = actions[1] else {
            panic!("{actions:?}");
        };
        voice.speech_finished(id, 2_000);
        let actions = voice.tick(17_000);
        assert_eq!(actions[0], Action::StopCapture);
        assert_eq!(actions[1], Action::Navigate(target(TargetKind::Task)));
        let Action::Speak { id, ref text } = actions[2] else {
            panic!("{actions:?}");
        };
        assert_eq!(text, "First?");

        voice.speech_finished(id, 18_000);
        let actions = voice.tick(33_000);
        assert!(
            matches!(&actions[2], Action::Speak { text, .. } if text == "Second?"),
            "{actions:?}"
        );
    }

    #[test]
    fn a_system_question_is_dropped_while_voice_is_off_or_unavailable() {
        let mut voice = Voice::default();
        assert_eq!(voice.prompt("Hello?", target(TargetKind::Task)), []);
        voice.turn_on(false);
        assert_eq!(voice.prompt("Hello?", target(TargetKind::Task)), []);
        voice.models_ready();
        assert_eq!(voice.state(), &State::Waiting, "nothing was queued");
    }

    #[test]
    fn turning_on_without_models_downloads_them_first() {
        let mut voice = Voice::default();
        assert_eq!(voice.turn_on(false), [Action::FetchModels]);
        assert_eq!(voice.state().label(), "Downloading voice models · 0%");
        voice.download_progress(40);
        assert_eq!(voice.state().label(), "Downloading voice models · 40%");
        assert_eq!(
            voice.turn_on(false),
            [],
            "a download in flight is not started twice"
        );
        assert_eq!(voice.models_ready(), [Action::StartWake]);
        assert_eq!(voice.state(), &State::Waiting);
        assert_eq!(voice.models_ready(), [], "only a download ends in a start");
    }

    #[test]
    fn a_failed_download_says_so_and_can_be_retried() {
        let mut voice = Voice::default();
        voice.turn_on(false);
        voice.download_failed("the connection dropped");
        let State::Unavailable(why) = voice.state().clone() else {
            panic!("{:?}", voice.state());
        };
        assert_eq!(why.label(), "Voice models did not download");
        assert!(why.reason().contains("the connection dropped"));
        assert_eq!(voice.turn_on(false), [Action::FetchModels]);
    }

    #[test]
    fn launch_restores_the_mode_but_never_downloads() {
        let mut voice = Voice::default();
        assert_eq!(voice.restore(true), [Action::StartWake]);
        let mut voice = Voice::default();
        assert_eq!(voice.restore(false), []);
        assert_eq!(
            voice.state(),
            &State::Unavailable(Unavailable::ModelsMissing)
        );
        assert!(voice.state().is_on(), "the choice is kept");
    }

    #[test]
    fn a_lost_microphone_stops_everything_and_says_how_to_fix_it() {
        let (mut voice, _) = speaking(0);
        voice.prompt("Later?", target(TargetKind::Task));
        assert_eq!(
            voice.engine_failed(Failure::PermissionDenied.into()),
            [Action::StopSpeaking, Action::StopWake]
        );
        assert_eq!(voice.state().label(), "Microphone access is off");
        assert_eq!(voice.wake(0), []);
        assert_eq!(voice.turn_on(true), [Action::StartWake]);
        assert_eq!(
            voice.tick(1_000_000),
            [],
            "the queued question went with the failure"
        );
    }

    #[test]
    fn every_unavailable_state_has_a_label_a_reason_and_a_fix() {
        let cases = [
            (
                Unavailable::NoMicrophone("no input device".into()),
                "No microphone",
                "no input device",
            ),
            (
                Unavailable::PermissionDenied,
                "Microphone access is off",
                "microphone",
            ),
            (
                Unavailable::ModelsMissing,
                "Voice models are missing",
                "not every model",
            ),
            (
                Unavailable::Downloading { percent: 7 },
                "Downloading voice models · 7%",
                "GitHub",
            ),
            (
                Unavailable::DownloadFailed("timeout".into()),
                "Voice models did not download",
                "timeout",
            ),
            (
                Unavailable::EngineFailed("bad model".into()),
                "Voice is unavailable",
                "bad model",
            ),
        ];
        for (why, label, reason) in cases {
            assert_eq!(why.label(), label);
            assert!(why.reason().contains(reason), "{}", why.reason());
            assert!(why.fix().ends_with('.'), "{}", why.fix());
            assert_eq!(
                State::Unavailable(why).tone() == Tone::Faint,
                label.starts_with("Downloading")
            );
        }
        assert_eq!(
            Unavailable::from(Failure::NoMicrophone("x".into())),
            Unavailable::NoMicrophone("x".into())
        );
        assert!(matches!(
            Unavailable::from(Failure::Transcription("x".into())),
            Unavailable::EngineFailed(_)
        ));
        assert!(Failure::SpeechAccessDenied
            .message()
            .contains("Speech Recognition"));
    }

    #[test]
    fn a_failure_the_app_can_fix_offers_to_and_the_others_do_not() {
        assert_eq!(
            Failure::DictationOff.message(),
            "macOS Dictation is off. Turn it on in System Settings › Keyboard › Dictation, or choose the offline model in Voice settings."
        );
        for failure in [
            Failure::DictationOff,
            Failure::SpeechAccessDenied,
            Failure::DictationUnavailable("No English.".into()),
        ] {
            assert_eq!(
                failure.remedy(),
                Some(Remedy::UseOfflineModel),
                "{failure:?}"
            );
        }
        assert!(Failure::SpeechAccessDenied
            .message()
            .contains("offline model"));
        assert_eq!(Failure::ModelMissing.remedy(), Some(Remedy::Retry));
        assert!(Failure::ModelMissing.message().contains("not on this Mac"));
        assert_eq!(Failure::Transcription("x".into()).remedy(), None);
        assert_eq!(Failure::NotSetUp("x".into()).remedy(), None);

        assert_eq!(Unavailable::ModelsMissing.remedy(), Some(Remedy::Retry));
        assert_eq!(
            Unavailable::DownloadFailed("x".into()).remedy(),
            Some(Remedy::Retry)
        );
        assert_eq!(Unavailable::PermissionDenied.remedy(), None);
        assert_eq!(Unavailable::Downloading { percent: 1 }.remedy(), None);
        assert_eq!(Remedy::UseOfflineModel.label(), "Use the offline model");
        assert_eq!(Remedy::Retry.label(), "Retry");
    }

    #[test]
    fn every_state_says_what_it_is_in_words() {
        let cases = [
            (State::Off, "Voice off", Tone::Faint),
            (State::Waiting, "Listening for “Hey Autopilot”", Tone::Green),
            (
                State::Listening {
                    deadline: 0,
                    speaking: false,
                },
                "Listening…",
                Tone::Accent,
            ),
            (
                State::Thinking(Thinking::Transcribing { id: 1, resume: 0 }),
                "Thinking…",
                Tone::Accent,
            ),
            (State::Speaking { id: 1 }, "Speaking…", Tone::Accent),
            (
                State::Unavailable(Unavailable::PermissionDenied),
                "Microphone access is off",
                Tone::Amber,
            ),
        ];
        for (state, label, tone) in cases {
            assert_eq!(state.label(), label);
            assert_eq!(state.tone(), tone, "{label}");
        }
    }

    #[test]
    fn turning_off_stops_whatever_was_running() {
        assert_eq!(waiting().turn_off(), [Action::StopWake]);
        assert_eq!(sent(0).turn_off(), [Action::StopCapture, Action::StopWake]);
        let (mut voice, _) = speaking(0);
        assert_eq!(voice.turn_off(), [Action::StopSpeaking, Action::StopWake]);
        assert_eq!(voice.state(), &State::Off);
        assert_eq!(voice.turn_off(), []);
    }

    #[test]
    fn the_tail_of_the_wake_phrase_is_not_part_of_the_command() {
        assert_eq!(
            strip_wake_phrase("Hey Autopilot, open billing"),
            "open billing"
        );
        assert_eq!(strip_wake_phrase("pilot. Open billing"), "Open billing");
        assert_eq!(
            strip_wake_phrase("Hey auto pilot open billing"),
            "open billing"
        );
        assert_eq!(
            strip_wake_phrase("Pilots are waiting"),
            "Pilots are waiting"
        );
        assert_eq!(strip_wake_phrase("Hey Autopilot"), "");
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

    #[test]
    fn a_reply_keeps_which_tier_answered_until_the_next_one() {
        let mut voice = Voice::default();
        voice.turn_on(true);
        voice.wake(0);
        voice.speech_started();
        let [Action::Transcribe { id }] = voice.utterance_ended()[..] else {
            panic!("expected a transcription");
        };
        voice.transcribed(id, "open the board", 1_000);
        let via = VoiceVia {
            tier: 0,
            ms: 380,
            ..VoiceVia::default()
        };
        voice.reply("Showing the board of Atlas.", Some(via.clone()), 1_400);
        assert_eq!(voice.answered, Some(via.clone()));
        assert_eq!(view::answered_label(&via), "Answered in 0.4 s · instant");
    }

    #[test]
    fn why_a_command_went_to_the_agent_is_kept_while_it_is_answered() {
        let route = VoiceRoute {
            reason: "low_confidence".into(),
            confidence: Some(0.42),
            threshold: Some(0.6),
        };
        let mut idle = waiting();
        idle.routed(route.clone());
        assert_eq!(
            idle.route, None,
            "a replayed event outside an exchange is ignored"
        );

        let mut voice = sent(0);
        voice.routed(route.clone());
        assert_eq!(
            view::thinking_label(voice.route.as_ref()),
            "Thinking… (Jev was not confident: 0.42)"
        );
        let via = VoiceVia {
            tier: 2,
            ms: 9_000,
            reason: Some(route.reason.clone()),
            confidence: route.confidence,
            threshold: route.threshold,
        };
        voice.reply("It needs database credentials.", Some(via.clone()), 9_000);
        assert_eq!(voice.route, None);
        assert_eq!(
            view::answered_label(voice.answered.as_ref().unwrap()),
            "Answered in 9.0 s · agent (Jev was not confident: 0.42)"
        );
    }

    #[test]
    fn an_empty_reply_ends_the_exchange_without_a_word() {
        let mut voice = sent(0);
        voice.reply = Some("Showing the board.".into());
        assert_eq!(voice.reply("", None, 1_000), [Action::StopCapture]);
        assert_eq!(voice.state(), &State::Waiting, "no follow-up window opens");
        assert_eq!(
            voice.reply.as_deref(),
            Some("Showing the board."),
            "the last real reply stays on show"
        );
        let mut blank = sent(0);
        assert_eq!(blank.reply("  \n", None, 1_000), [Action::StopCapture]);
    }
}
