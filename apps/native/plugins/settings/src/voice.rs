//! Settings › Voice: whether voice mode is on, which engine turns speech into
//! text and where the audio goes for each, the voice that reads replies, and
//! the downloaded models. The host's voice service owns the state; this
//! shows the snapshot it publishes and asks for changes.

use autopilot_kit::screen::{self, section_head, ScreenEvent};
use autopilot_kit::WriteStatus;
use autopilot_shared::api::ApiClient;
use autopilot_shared::vault_store;
use autopilot_shared::voice::models::{installed_size, Installed};
use autopilot_shared::voice::say::best_voice;
use autopilot_shared::voice::settings::{Command, Snapshot, TRANSCRIBE_ENV};
use autopilot_shared::voice::view::jev_key_line;
use autopilot_shared::voice::{InstallJevView, State, SttEngine, SttProvider, VoiceSettings, WAKE_PHRASE};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, Banner, Button, ChoiceBuilder, DotTone, Field, Panel, Segmented, Select, StatusDot,
    Surface, Tag, TextInput,
};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, Window};
use zeroize::Zeroize;

const MODELS_HINT: &str = "Downloaded from the sherpa-onnx releases on GitHub the first time voice mode is turned on (a speech-to-text model only while the offline engine that runs it is chosen), checked against a pinned size and checksum, and kept in the app's support folder. The download sends nothing about you or your projects.";

pub struct VoicePanel {
    snapshot: Snapshot,
    command_input: Entity<TextInput>,
    key_input: Entity<TextInput>,
    key_saving: bool,
    key_error: Option<String>,
    /// The mode is waiting for a second press to delete the models.
    confirm_remove: bool,
    client: ApiClient,
    /// The install-wide Jev key is write-only; the field starts blank.
    jev_input: Entity<TextInput>,
    /// Whether a key exists, once the control plane has said.
    jev: Option<InstallJevView>,
    jev_status: WriteStatus,
}

impl EventEmitter<ScreenEvent> for VoicePanel {}

impl VoicePanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let jev_input = cx.new(|cx| TextInput::new("Jev API key", cx).secret());
        cx.observe(&jev_input, |_, _, cx| cx.notify()).detach();
        screen::fetch(
            &client,
            cx,
            |client| client.install_jev(),
            |this: &mut Self, result, _| this.jev = result.ok(),
        );
        let command_input = cx.new(|cx| TextInput::new("whisper-cli -m ggml-base.en.bin -nt -f", cx));
        let key_input = cx.new(|cx| TextInput::new("Paste the API key", cx).secret());
        cx.observe(&command_input, |_, _, cx| cx.notify()).detach();
        cx.observe(&key_input, |_, _, cx| cx.notify()).detach();
        Self {
            snapshot: Snapshot::default(),
            command_input,
            key_input,
            key_saving: false,
            key_error: None,
            confirm_remove: false,
            client,
            jev_input,
            jev: None,
            jev_status: WriteStatus::default(),
        }
    }

    /// Save the install-wide Jev key, or revoke it. The field is cleared
    /// after a save; the answer never contains the key.
    fn save_jev_key(&mut self, clear: bool, cx: &mut Context<Self>) {
        let mut key = self.jev_input.read(cx).text().trim().to_owned();
        if (!clear && key.is_empty()) || self.jev_status.busy {
            return;
        }
        self.jev_status.start();
        let done = if clear {
            "Jev key removed. Commands that are not exact go to the voice agent."
        } else {
            "Jev key saved for this install."
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let saved = client.save_install_jev_key((!clear).then_some(key.as_str()));
                key.zeroize();
                Ok(saved)
            },
            move |this: &mut Self, result, cx| {
                this.jev_status.busy = false;
                match result {
                    Ok(Ok(jev)) => {
                        this.jev = Some(jev);
                        this.jev_status.note = Some(done.to_owned());
                        this.jev_input.update(cx, |input, cx| input.clear(cx));
                    }
                    Ok(Err(error)) => this.jev_status.error = Some(error),
                    Err(error) => this.jev_status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn fast_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let configured = self.jev.as_ref().is_some_and(|jev| jev.configured);
        let saved_here = self.jev.as_ref().is_some_and(|jev| jev.source == Some(autopilot_shared::voice::JevKeySource::Install));
        Panel::new()
            .surface(Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head("Fast answers", None))
                    .child(div().flex_1())
                    .child(Tag::new(if configured { "configured" } else { "not configured" })),
            )
            .child(hint_text("Exact commands (open the board, what needs me, yes) are answered at once. With a Jev key, one quick decision picks the action for everything else that needs no reasoning; without one, or when Jev is slow or unsure, the voice agent answers. The popover shows which of the three answered and how long it took."))
            .children(self.jev.as_ref().map(|jev| hint_text(jev_key_line(jev))))
            .child(
                Field::new("Jev API key", self.jev_input.clone())
                    .hint("One key for the whole install, used for voice and by projects without a key of their own. Kept on the control plane and never shown again."),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::new("voice-jev-save", "Save key")
                            .primary()
                            .pending(self.jev_status.busy)
                            .disabled(self.jev_input.read(cx).text().trim().is_empty())
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_jev_key(false, cx))),
                    )
                    .child(
                        Button::new("voice-jev-remove", "Remove key")
                            .disabled(!saved_here || self.jev_status.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_jev_key(true, cx))),
                    ),
            )
            .children(self.jev_status.banners())
            .into_any_element()
    }

    /// The host's latest reading. The command field follows the saved
    /// command unless the user is part-way through changing it.
    pub fn set_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        if snapshot == self.snapshot {
            return;
        }
        let untouched = self.command_input.read(cx).text() == self.snapshot.settings.command;
        if untouched && snapshot.settings.command != self.snapshot.settings.command {
            let command = snapshot.settings.command.clone();
            self.command_input
                .update(cx, |input, cx| input.set_text(command, cx));
        }
        self.snapshot = snapshot;
        cx.notify();
    }

    fn settings(&self) -> &VoiceSettings {
        &self.snapshot.settings
    }

    fn change(&mut self, change: impl FnOnce(&mut VoiceSettings), cx: &mut Context<Self>) {
        let mut settings = self.settings().clone();
        change(&mut settings);
        cx.emit(ScreenEvent::Voice(Command::Settings(settings)));
    }

    fn save_key(&mut self, cx: &mut Context<Self>) {
        let mut key = self.key_input.read(cx).text().trim().to_owned();
        if key.is_empty() || self.key_saving {
            return;
        }
        let provider = self.settings().provider;
        self.key_saving = true;
        self.key_error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let result = vault_store::default_store().write(provider.key_account(), &key);
                    key.zeroize();
                    result
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.key_saving = false;
                match result {
                    Ok(()) => {
                        this.key_input.update(cx, |input, cx| input.clear(cx));
                        this.change(|settings| settings.key_saved(provider), cx);
                    }
                    Err(_) => {
                        this.key_error = Some(format!(
                            "The {} key could not be saved to this computer's secure store.",
                            provider.label()
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn mode_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let state = &self.snapshot.state;
        let mut panel = Panel::new()
            .surface(Surface::Raised)
            .p(px(14.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(StatusDot::new(DotTone::from(state.tone())))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(state.label()))
                    .child(div().flex_1())
                    .child(
                        Segmented::new("voice-settings-mode")
                            .items(["Off", "On"])
                            .selected(usize::from(state.is_on()))
                            .on_select(cx.listener(|_, ix: &usize, _, cx| {
                                cx.emit(ScreenEvent::Voice(Command::Enable(*ix == 1)));
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(format!(
                        "While it is on, Autopilot listens on this Mac for “{WAKE_PHRASE}”. After the phrase it takes one spoken command, sends its text to the voice agent and reads the reply aloud. It stops listening after 15 seconds without speech, and listens for 15 seconds after each reply so a follow-up needs no wake phrase. The same control is in the status bar."
                    )),
            );
        if let State::Unavailable(why) = state {
            panel = panel
                .child(Banner::warning(why.reason()))
                .child(hint_text(why.fix()));
        }
        panel.into_any_element()
    }

    fn engine_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.settings().clone();
        let engine_ix = SttEngine::ALL.iter().position(|engine| *engine == settings.engine);
        let mut panel = Panel::new()
            .surface(Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(section_head("Speech to text", None))
            .child(
                Field::new(
                    "Engine",
                    Select::new("voice-engine")
                        .options(SttEngine::ALL.iter().map(|engine| engine.label()))
                        .selected(engine_ix)
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            if let Some(engine) = SttEngine::ALL.get(*ix).copied() {
                                this.change(|settings| settings.engine = engine, cx);
                            }
                        })),
                )
                .hint(settings.engine.audio_goes(settings.provider)),
            );
        match settings.engine {
            SttEngine::Offline | SttEngine::OfflineLarge | SttEngine::Dictation => {}
            SttEngine::Command => {
                let typed = self.command_input.read(cx).text().to_owned();
                let from_env = std::env::var(TRANSCRIBE_ENV).is_ok_and(|v| !v.trim().is_empty());
                let hint = format!(
                    "It is given the path of a 16-bit mono WAV file as its last argument and prints the transcript. Left blank, {TRANSCRIBE_ENV} is used; it is {}.",
                    if from_env { "set" } else { "not set" }
                );
                panel = panel
                    .child(Field::new("Command", self.command_input.clone()).hint(hint))
                    .child(
                        div().flex().child(
                            Button::new("voice-command-save", "Save command")
                                .primary()
                                .disabled(typed == settings.command)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    let command = this.command_input.read(cx).text().trim().to_owned();
                                    this.change(|settings| settings.command = command, cx);
                                })),
                        ),
                    );
            }
            SttEngine::ApiKey => {
                let provider_ix = SttProvider::ALL.iter().position(|p| *p == settings.provider);
                let saved = settings.has_key(settings.provider);
                let key_hint = if saved {
                    format!("A key for {} is saved in this computer's secure store. Saving another replaces it. It is never shown again.", settings.provider.label())
                } else {
                    "Kept in this computer's secure store (the Keychain on a Mac), never in a file or on the control plane.".to_owned()
                };
                panel = panel
                    .child(Field::new(
                        "Provider",
                        Select::new("voice-provider")
                            .options(SttProvider::ALL.iter().map(|provider| provider.label()))
                            .selected(provider_ix)
                            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                if let Some(provider) = SttProvider::ALL.get(*ix).copied() {
                                    this.change(|settings| settings.provider = provider, cx);
                                }
                            })),
                    ))
                    .child(Field::new("API key", self.key_input.clone()).hint(key_hint))
                    .children(self.key_error.clone().map(Banner::error))
                    .child(
                        div().flex().items_center().gap(px(8.)).child(
                            Button::new("voice-key-save", "Save key")
                                .primary()
                                .pending(self.key_saving)
                                .disabled(self.key_input.read(cx).text().trim().is_empty())
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_key(cx))),
                        )
                        .children(saved.then(|| Tag::new("Key saved"))),
                    );
            }
        }
        panel.into_any_element()
    }

    fn voice_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let voices: Vec<String> = self
            .snapshot
            .voices
            .iter()
            .filter(|voice| voice.is_english())
            .map(|voice| voice.name.clone())
            .collect();
        let best = match best_voice(&self.snapshot.voices) {
            Some(voice) => format!("Best installed · {}", voice.name),
            None => "Best installed · the system voice".to_owned(),
        };
        let chosen = self.settings().voice.clone();
        let selected = match &chosen {
            Some(name) => voices.iter().position(|voice| voice == name).map(|ix| ix + 1),
            None => Some(0),
        };
        let names = voices.clone();
        Panel::new()
            .surface(Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(section_head("Replies", None))
            .child(
                Field::new(
                    "Voice",
                    Select::new("voice-reply-voice")
                        .options(std::iter::once(best).chain(voices))
                        .selected(selected)
                        .placeholder(chosen.unwrap_or_default())
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            let voice = ix.checked_sub(1).and_then(|ix| names.get(ix).cloned());
                            this.change(|settings| settings.voice = voice, cx);
                        })),
                )
                .hint("Replies are read by this Mac's own voices. Premium and Enhanced voices sound best; add them under System Settings › Accessibility › Spoken Content › System Voice › Manage Voices."),
            )
            .into_any_element()
    }

    fn models_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let models = &self.snapshot.models;
        let any_installed = models.iter().any(|model| model.installed);
        let row = |model: &Installed| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(StatusDot::new(if model.installed {
                            DotTone::Live
                        } else {
                            DotTone::Idle
                        }))
                        .child(div().child(model.name.clone()))
                        .child(Tag::new(model.state())),
                )
                .child(
                    div()
                        .pl(px(14.))
                        .text_size(text::small())
                        .text_color(color(if model.licence_verified {
                            base.faint
                        } else {
                            base.amber
                        }))
                        .child(format!("Licence: {}", model.licence)),
                )
        };
        let remove = if self.confirm_remove {
            Button::new("voice-models-remove", "Remove and turn voice mode off")
        } else {
            Button::new("voice-models-remove", "Remove models")
        }
        .danger()
        .disabled(!any_installed)
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            if this.confirm_remove {
                cx.emit(ScreenEvent::Voice(Command::RemoveModels));
            }
            this.confirm_remove = !this.confirm_remove;
            cx.notify();
        }));
        Panel::new()
            .surface(Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head("Models", None))
                    .child(div().flex_1())
                    .children(any_installed.then(|| {
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(format!("{} on this Mac", installed_size(models)))
                    }))
                    .child(remove),
            )
            .children(models.iter().map(row))
            .child(hint_text(MODELS_HINT))
            .into_any_element()
    }
}

impl Render for VoicePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(self.mode_panel(cx))
            .child(self.engine_panel(cx))
            .child(self.fast_panel(cx))
            .child(self.voice_panel(cx))
            .child(self.models_panel(cx))
    }
}
