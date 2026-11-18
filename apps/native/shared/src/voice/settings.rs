//! What the user chose for voice mode, kept in the window's state file, and
//! what Settings and the host exchange about it.

use super::models::Installed;
use super::say::SayVoice;
use super::State;
use serde::{Deserialize, Serialize};

/// The env var naming a transcription command, used when Settings has none.
/// It is run through `sh` with the path of a 16-bit mono WAV file as its last
/// argument and prints the transcript on stdout.
pub const TRANSCRIBE_ENV: &str = "AUTOPILOT_TRANSCRIBE_COMMAND";

/// Which engine turns a spoken command into text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SttEngine {
    Command,
    ApiKey,
    /// Apple's recogniser, required to run on this Mac. Also what an engine
    /// this build does not know reads as.
    #[default]
    #[serde(other)]
    OnDevice,
}

impl SttEngine {
    pub const ALL: [SttEngine; 3] = [SttEngine::OnDevice, SttEngine::Command, SttEngine::ApiKey];

    pub fn label(self) -> &'static str {
        match self {
            SttEngine::OnDevice => "On-device",
            SttEngine::Command => "Whisper command",
            SttEngine::ApiKey => "API key",
        }
    }

    /// Where a spoken command's audio goes, said plainly.
    pub fn audio_goes(self, provider: SttProvider) -> String {
        match self {
            SttEngine::OnDevice => "Audio goes nowhere: Apple's speech recogniser runs on this Mac, and the clip is deleted as soon as its text arrives.".into(),
            SttEngine::Command => "Audio goes to the command below, as a temporary WAV file that is deleted when the command finishes. Where it goes from there is up to that command.".into(),
            SttEngine::ApiKey => format!(
                "Audio of each spoken command goes to {}. This engine is not set up yet; until it is, commands are not transcribed.",
                provider.label()
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SttProvider {
    Xai,
    #[default]
    #[serde(other)]
    OpenAi,
}

impl SttProvider {
    pub const ALL: [SttProvider; 2] = [SttProvider::OpenAi, SttProvider::Xai];

    pub fn label(self) -> &'static str {
        match self {
            SttProvider::OpenAi => "OpenAI",
            SttProvider::Xai => "xAI",
        }
    }

    /// The Keychain account its key is stored under.
    pub fn key_account(self) -> &'static str {
        match self {
            SttProvider::OpenAi => "voice-stt-key-openai",
            SttProvider::Xai => "voice-stt-key-xai",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceSettings {
    /// Voice mode is on; restored at launch.
    pub enabled: bool,
    pub engine: SttEngine,
    /// The transcription command; blank falls back to [`TRANSCRIBE_ENV`].
    pub command: String,
    pub provider: SttProvider,
    /// The `say` voice for replies; `None` is the best installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    /// Providers whose key is in the Keychain. The key itself is never here.
    pub keys: Vec<SttProvider>,
}

impl VoiceSettings {
    /// The command to run: the one in Settings, else the environment's.
    pub fn transcribe_command(&self, env: Option<&str>) -> Option<String> {
        [Some(self.command.as_str()), env]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|command| !command.is_empty())
            .map(str::to_owned)
    }

    pub fn has_key(&self, provider: SttProvider) -> bool {
        self.keys.contains(&provider)
    }

    pub fn key_saved(&mut self, provider: SttProvider) {
        if !self.has_key(provider) {
            self.keys.push(provider);
        }
    }
}

/// Voice mode as every view sees it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub settings: VoiceSettings,
    pub state: State,
    pub models: Vec<Installed>,
    /// The installed system voices, for the reply-voice choice.
    pub voices: Vec<SayVoice>,
}

/// What Settings asks the host to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Turn the mode on or off.
    Enable(bool),
    /// Replace the settings. `enabled` is ignored: [`Command::Enable`] owns it.
    Settings(VoiceSettings),
    /// Delete the downloaded models; turns the mode off first.
    RemoveModels,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::ViewState;

    #[test]
    fn settings_round_trip_through_the_state_file() {
        let dir = std::env::temp_dir().join(format!("ap-voice-settings-{}", std::process::id()));
        let path = dir.join("state.json");
        let settings = VoiceSettings {
            enabled: true,
            engine: SttEngine::Command,
            command: "whisper-cli -m base.en -f".into(),
            provider: SttProvider::Xai,
            voice: Some("Zoe (Enhanced)".into()),
            keys: vec![SttProvider::Xai],
        };
        let state = ViewState {
            voice: settings.clone(),
            ..ViewState::default()
        };
        state.save(&path).expect("save");
        assert_eq!(ViewState::load(&path).voice, settings);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_state_file_from_before_voice_mode_reads_as_off_with_the_defaults() {
        let state: ViewState = serde_json::from_str(r#"{"projectId":"proj_1"}"#).unwrap();
        assert_eq!(state.voice, VoiceSettings::default());
        assert!(!state.voice.enabled);
        assert_eq!(state.voice.engine, SttEngine::OnDevice);
    }

    #[test]
    fn an_engine_or_provider_a_later_build_added_falls_back_to_the_default() {
        let settings: VoiceSettings = serde_json::from_str(
            r#"{"enabled":true,"engine":"cloud-relay","provider":"later","voice":null}"#,
        )
        .unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.engine, SttEngine::OnDevice);
        assert_eq!(settings.provider, SttProvider::OpenAi);
        assert_eq!(
            serde_json::to_value(SttEngine::ApiKey).unwrap(),
            serde_json::json!("api-key")
        );
    }

    #[test]
    fn the_settings_command_wins_over_the_environment() {
        let mut settings = VoiceSettings::default();
        assert_eq!(settings.transcribe_command(None), None);
        assert_eq!(settings.transcribe_command(Some("  ")), None);
        assert_eq!(
            settings.transcribe_command(Some(" env-whisper ")).as_deref(),
            Some("env-whisper")
        );
        settings.command = " whisper-cli -f ".into();
        assert_eq!(
            settings.transcribe_command(Some("env-whisper")).as_deref(),
            Some("whisper-cli -f")
        );
    }

    #[test]
    fn every_engine_says_where_audio_goes() {
        assert!(SttEngine::OnDevice.audio_goes(SttProvider::OpenAi).contains("nowhere"));
        assert!(SttEngine::Command.audio_goes(SttProvider::OpenAi).contains("the command below"));
        let api = SttEngine::ApiKey.audio_goes(SttProvider::Xai);
        assert!(api.contains("xAI") && api.contains("not set up yet"), "{api}");
    }

    #[test]
    fn a_saved_key_is_remembered_once_per_provider() {
        let mut settings = VoiceSettings::default();
        settings.key_saved(SttProvider::Xai);
        settings.key_saved(SttProvider::Xai);
        assert_eq!(settings.keys, [SttProvider::Xai]);
        assert!(!settings.has_key(SttProvider::OpenAi));
        assert_ne!(
            SttProvider::OpenAi.key_account(),
            SttProvider::Xai.key_account()
        );
    }
}
