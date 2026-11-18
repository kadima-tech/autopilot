//! Reading a reply aloud through the system voice (`say`), stoppable
//! mid-sentence so the wake phrase can barge in.

use autopilot_shared::voice::say::{chosen_voice, parse_voices, SayVoice};
use std::io::Write;
use std::process::{Child, Command, Stdio};

pub trait TextToSpeech {
    /// Start reading `text`; `None` where there is no voice to read it.
    fn speak(&self, text: &str) -> Option<Box<dyn Utterance>>;
}

/// A reply being read aloud. Dropping it stops it.
pub trait Utterance {
    fn finished(&mut self) -> bool;
    fn stop(&mut self);
}

/// The voices `say` can use; empty where there is no `say`.
pub fn installed_voices() -> Vec<SayVoice> {
    Command::new("say")
        .args(["-v", "?"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|output| parse_voices(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

/// `say`, in the chosen voice or the best one installed.
pub struct Say {
    voice: Option<String>,
}

impl Say {
    pub fn new(voices: &[SayVoice], choice: Option<&str>) -> Self {
        Self {
            voice: chosen_voice(voices, choice).map(str::to_owned),
        }
    }

    fn arguments(&self) -> Vec<&str> {
        let mut arguments = Vec::new();
        if let Some(voice) = &self.voice {
            arguments.extend(["-v", voice.as_str()]);
        }
        arguments.extend(["-f", "-"]);
        arguments
    }
}

impl TextToSpeech for Say {
    fn speak(&self, text: &str) -> Option<Box<dyn Utterance>> {
        let mut child = Command::new("say")
            .args(self.arguments())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(text.as_bytes()).ok()?;
        Some(Box::new(Speech(child)))
    }
}

struct Speech(Child);

impl Utterance for Speech {
    fn finished(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }

    fn stop(&mut self) {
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

    #[test]
    fn the_chosen_or_best_voice_is_named_and_the_text_comes_from_stdin() {
        let voices = parse_voices("Albert en_US # Hi\nZoe (Enhanced) en_US # Hi");
        assert_eq!(
            Say::new(&voices, None).arguments(),
            ["-v", "Zoe (Enhanced)", "-f", "-"]
        );
        assert_eq!(
            Say::new(&voices, Some("Albert")).arguments(),
            ["-v", "Albert", "-f", "-"]
        );
        assert_eq!(
            Say::new(&[], Some("Gone")).arguments(),
            ["-f", "-"],
            "the system voice"
        );
    }
}
