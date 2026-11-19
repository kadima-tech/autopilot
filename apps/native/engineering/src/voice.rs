//! Voice mode in the app: the host-owned service that runs the
//! `autopilot_shared::voice` state machine on the real engines
//! (`autopilot_voice`), and the status bar's voice popover.
//!
//! The machine decides; this only carries out its actions and reports back
//! what the microphone, the models, the control plane and the speaker did.
//! A command is answered here, from what the app already holds, whenever
//! `autopilot_shared::voice::command` can; only the rest is sent.

use crate::shell::status_bar::VoiceSegment;
use autopilot_kit::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::chat::{ChatSurface, ChatTurnState};
use autopilot_shared::present::short;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::voice::models::{self, manifest, Http};
use autopilot_shared::voice::settings::{Command, Snapshot};
use autopilot_shared::voice::command::{self, Local, Scene};
use autopilot_shared::voice::{
    self as rules, Action, Origin, Remedy, State, SttEngine, Unavailable, Voice, VoiceEvent,
    VoiceSettings, VoiceTarget, VoiceVia,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{clamped, hint_text, popover, Banner, Button, ChoiceBuilder, Segmented};
use autopilot_voice::listener::Listener;
use autopilot_voice::pipeline::Heard;
use autopilot_voice::sherpa::{SileroGate, SherpaWake};
use autopilot_voice::stt;
use autopilot_voice::tts::{installed_voices, Say, TextToSpeech, Utterance};
use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, EventEmitter, Window};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(250);
/// The longest "last heard" or "last reply" the popover shows.
const LINE_LIMIT: usize = 180;

pub enum ServiceEvent {
    /// The agent (or a system question) points at something: show it.
    Navigate(Box<VoiceTarget>),
    /// The settings or the state changed: save them and tell the views.
    Changed,
    /// Open Settings on the Voice section.
    OpenSettings,
}

impl EventEmitter<ServiceEvent> for VoiceService {}

/// What background work reports back.
enum Signal {
    Heard(Heard),
    /// The microphone opened (or did not) for the given start.
    Listening(u64, Result<Listener, Unavailable>),
    Progress(u8),
    Fetched(Result<Vec<String>, String>),
    Voices(Vec<autopilot_shared::voice::say::SayVoice>),
}

pub struct VoiceService {
    client: ApiClient,
    machine: Voice,
    settings: VoiceSettings,
    /// Where the models are kept; `None` without a home directory.
    root: Option<PathBuf>,
    snapshot: Snapshot,
    listener: Option<Listener>,
    /// Which microphone start is current; a slower, older one is dropped.
    start: u64,
    /// A model download is running; a second one would fight it for the
    /// same folder.
    fetching: bool,
    speaking: Option<(u64, Box<dyn Utterance>)>,
    clock: Instant,
    signals: UnboundedSender<Signal>,
    open: bool,
    /// What the app holds that a command can be answered from; the host keeps it current.
    scene: Scene,
    /// A command answered here, and how long that took, until the machine's other actions for it are done.
    answered: Option<(Local, u64)>,
}

impl VoiceService {
    pub fn new(client: ApiClient, settings: VoiceSettings, cx: &mut Context<Self>) -> Self {
        let (signals, mut inbox) = unbounded::<Signal>();
        cx.spawn(async move |this, cx| {
            while let Some(signal) = inbox.next().await {
                if this.update(cx, |this, cx| this.on_signal(signal, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK).await;
            if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                break;
            }
        })
        .detach();
        let voices = signals.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = voices.unbounded_send(Signal::Voices(installed_voices()));
            })
            .detach();

        let mut service = Self {
            client,
            machine: Voice::default(),
            settings,
            root: models::voice_dir(),
            snapshot: Snapshot::default(),
            listener: None,
            start: 0,
            fetching: false,
            speaking: None,
            clock: Instant::now(),
            signals,
            open: false,
            scene: Scene::default(),
            answered: None,
        };
        if service.settings.enabled {
            let actions = service.machine.restore(service.models_ready());
            service.perform(actions, cx);
        }
        service.refresh_snapshot();
        service
    }

    fn now(&self) -> rules::Millis {
        self.clock.elapsed().as_millis() as rules::Millis
    }

    fn models_ready(&self) -> bool {
        self.root
            .as_deref()
            .is_some_and(|root| manifest().ready(root, self.settings.engine))
    }

    /// Voice mode as the views see it.
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn settings(&self) -> &VoiceSettings {
        &self.settings
    }

    fn refresh_snapshot(&mut self) {
        self.snapshot = Snapshot {
            settings: self.settings.clone(),
            state: self.machine.state().clone(),
            models: self
                .root
                .as_deref()
                .map(|root| manifest().status(root, self.settings.engine))
                .unwrap_or_default(),
            voices: std::mem::take(&mut self.snapshot.voices),
        };
    }

    /// Carry out the machine's actions, then let the host know.
    fn perform(&mut self, actions: Vec<Action>, cx: &mut Context<Self>) {
        for action in actions {
            self.act(action, cx);
        }
        // After the loop: the reply stops the capture the machine started alongside the command.
        if let Some((local, ms)) = self.answered.take() {
            if let Some(target) = local.target {
                cx.emit(ServiceEvent::Navigate(Box::new(target)));
            }
            let via = VoiceVia { tier: 0, ms, ..VoiceVia::default() };
            let actions = self.machine.reply(&local.say, Some(via), self.now());
            return self.perform(actions, cx);
        }
        let before = (self.snapshot.state.clone(), self.snapshot.settings.clone());
        self.refresh_snapshot();
        if before != (self.snapshot.state.clone(), self.snapshot.settings.clone()) {
            cx.emit(ServiceEvent::Changed);
        }
        cx.notify();
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::FetchModels => self.fetch_models(cx),
            Action::StartWake => self.start_listening(cx),
            Action::StopWake => {
                self.start += 1;
                self.listener = None;
                stt::unload();
            }
            Action::StartCapture { after_wake } => {
                if let Some(listener) = &self.listener {
                    listener.start_capture(after_wake);
                }
            }
            Action::StopCapture => {
                if let Some(listener) = &self.listener {
                    listener.stop_capture();
                }
            }
            Action::Transcribe { id } => self.transcribe(id, cx),
            Action::Send { text, about } => {
                // A system question's answer is about something only the server can act on.
                if about.is_none() {
                    let started = Instant::now();
                    self.scene.last_reply_asked = self.machine.reply.as_deref().is_some_and(|reply| reply.contains('?'));
                    if let Some(local) = command::answer(&self.scene, &text) {
                        self.answered = Some((local, started.elapsed().as_millis() as u64));
                        return;
                    }
                }
                let view = self.scene.view.clone();
                screen::fetch(
                    &self.client,
                    cx,
                    move |client| {
                        let key = autopilot_shared::api::idempotency_key();
                        client.voice_send(&text, &key, Origin::User, about.as_ref(), view.as_ref())
                    },
                    |this, result, cx| {
                        if let Err(error) = result {
                            let actions = this.machine.send_failed(error.message());
                            this.perform(actions, cx);
                        }
                    },
                );
            }
            Action::StopTurn => {
                screen::fetch(&self.client, cx, |client| client.voice_stop(), |_, _, _| {});
            }
            Action::Speak { id, text } => {
                let voice = Say::new(&self.snapshot.voices, self.settings.voice.as_deref());
                match voice.speak(&text) {
                    Some(utterance) => self.speaking = Some((id, utterance)),
                    None => {
                        let actions = self.machine.speech_finished(id, self.now());
                        self.perform(actions, cx);
                    }
                }
            }
            Action::StopSpeaking => self.speaking = None,
            Action::Navigate(target) => cx.emit(ServiceEvent::Navigate(Box::new(target))),
        }
    }

    fn fetch_models(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            self.machine
                .download_failed("this Mac has no home directory to keep them in");
            return;
        };
        if std::mem::replace(&mut self.fetching, true) {
            return;
        }
        let (signals, engine) = (self.signals.clone(), self.settings.engine);
        cx.background_executor()
            .spawn(async move {
                let progress = signals.clone();
                let result = manifest().fetch_missing(&root, engine, &Http, &mut |percent| {
                    let _ = progress.unbounded_send(Signal::Progress(percent));
                });
                let _ = signals.unbounded_send(Signal::Fetched(result));
            })
            .detach();
    }

    /// Load the models and open the microphone, off the UI thread.
    fn start_listening(&mut self, cx: &mut Context<Self>) {
        self.start += 1;
        let (start, signals, root) = (self.start, self.signals.clone(), self.root.clone());
        let engine = self.engine();
        cx.background_executor()
            .spawn(async move {
                let heard = signals.clone();
                let listener = root
                    .ok_or_else(|| "no home directory".to_owned())
                    .and_then(|root| {
                        Ok((
                            SherpaWake::load(manifest(), &root)?,
                            SileroGate::load(manifest(), &root)?,
                        ))
                    })
                    .map_err(Unavailable::EngineFailed)
                    .and_then(|(wake, gate)| {
                        Listener::start(Box::new(wake), Box::new(gate), move |event| {
                            let _ = heard.unbounded_send(Signal::Heard(event));
                        })
                        .map_err(Unavailable::from)
                    });
                let _ = signals.unbounded_send(Signal::Listening(start, listener));
                engine.warm();
            })
            .detach();
    }

    fn engine(&self) -> Box<dyn stt::SpeechToText> {
        stt::engine(&self.settings, self.root.as_deref())
    }

    fn transcribe(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(clip) = self.listener.as_ref().and_then(Listener::take_clip) else {
            let actions = self.machine.transcribed(id, "", self.now());
            return self.perform(actions, cx);
        };
        let engine = self.engine();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { engine.transcribe(&clip) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let actions = match result {
                    Ok(transcript) => this.machine.transcribed(id, &transcript, this.now()),
                    Err(failure) => this.machine.transcription_failed(id, failure),
                };
                this.perform(actions, cx);
            });
        })
        .detach();
    }

    fn on_signal(&mut self, signal: Signal, cx: &mut Context<Self>) {
        let now = self.now();
        let actions = match signal {
            Signal::Heard(Heard::Wake) => self.machine.wake(now),
            Signal::Heard(Heard::SpeechStarted) => {
                self.machine.speech_started();
                Vec::new()
            }
            Signal::Heard(Heard::UtteranceEnded) => self.machine.utterance_ended(),
            Signal::Heard(Heard::Failed(failure)) => self.machine.engine_failed(failure.into()),
            Signal::Listening(start, _) if start != self.start => Vec::new(),
            Signal::Listening(_, Ok(listener)) => {
                self.listener = Some(listener);
                Vec::new()
            }
            Signal::Listening(_, Err(why)) => self.machine.engine_failed(why),
            Signal::Progress(percent) => {
                self.machine.download_progress(percent);
                Vec::new()
            }
            Signal::Fetched(result) => {
                self.fetching = false;
                let waiting = matches!(
                    self.machine.state(),
                    State::Unavailable(Unavailable::Downloading { .. })
                );
                match result {
                    // The engine was changed while its models were downloading.
                    Ok(_) if waiting && !self.models_ready() => {
                        self.fetch_models(cx);
                        Vec::new()
                    }
                    Ok(skipped) => {
                        for why in skipped {
                            eprintln!("[native] an optional voice model was skipped: {why}");
                        }
                        self.machine.models_ready()
                    }
                    Err(why) => {
                        self.machine.download_failed(why);
                        Vec::new()
                    }
                }
            }
            Signal::Voices(voices) => {
                self.snapshot.voices = voices;
                cx.emit(ServiceEvent::Changed);
                Vec::new()
            }
        };
        self.perform(actions, cx);
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if !self.machine.state().is_on() {
            return;
        }
        let now = self.now();
        let mut actions = Vec::new();
        if let Some((id, utterance)) = &mut self.speaking {
            if utterance.finished() {
                let id = *id;
                self.speaking = None;
                actions.extend(self.machine.speech_finished(id, now));
            }
        }
        actions.extend(self.machine.tick(now));
        if !actions.is_empty() {
            self.perform(actions, cx);
        }
    }

    /// The voice chat's events, from the live stream.
    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        let StreamMessage::Chat {
            surface,
            id,
            event: Some(event),
        } = message
        else {
            return;
        };
        if surface != "supervisor" || id != rules::CHAT_ID {
            return;
        }
        let actions = match VoiceEvent::read(event) {
            Some(VoiceEvent::Reply { text, via }) => self.machine.reply(&text, via, self.now()),
            Some(VoiceEvent::Focus(target)) => self.machine.focus(target),
            Some(VoiceEvent::TurnFailed(why)) => self.machine.turn_failed(why),
            Some(VoiceEvent::Route(route)) => {
                self.machine.routed(route);
                Vec::new()
            }
            None => return,
        };
        self.perform(actions, cx);
    }

    pub fn apply(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Enable(on) => self.set_enabled(on, cx),
            Command::Settings(settings) => {
                let engine_changed = settings.engine != self.settings.engine;
                self.settings = VoiceSettings {
                    enabled: self.settings.enabled,
                    ..settings
                };
                let actions = if engine_changed {
                    self.machine.dismiss_problem();
                    self.follow_engine()
                } else {
                    Vec::new()
                };
                self.perform(actions, cx);
            }
            Command::RemoveModels => {
                self.set_enabled(false, cx);
                stt::unload();
                if let Some(root) = &self.root {
                    if let Err(error) = manifest().remove(root) {
                        eprintln!("[native] could not remove the voice models: {error}");
                    }
                }
                self.perform(Vec::new(), cx);
            }
        }
    }

    /// Start over, downloading what is missing, as turning the mode off and
    /// on would.
    fn restart(&mut self) -> Vec<Action> {
        self.speaking = None;
        let mut actions = self.machine.turn_off();
        actions.extend(self.machine.turn_on(self.models_ready()));
        actions
    }

    /// The engine was changed while the mode is on: get the models it needs,
    /// or start now that nothing is missing any more.
    fn follow_engine(&mut self) -> Vec<Action> {
        match self.machine.state() {
            State::Off | State::Unavailable(Unavailable::Downloading { .. }) => Vec::new(),
            State::Unavailable(why) if why.remedy().is_none() => Vec::new(),
            State::Unavailable(_) => self.restart(),
            _ if self.models_ready() => {
                stt::unload();
                Vec::new()
            }
            _ => self.restart(),
        }
    }

    /// The user pressed the fix offered beside a problem.
    fn remedy(&mut self, remedy: Remedy, cx: &mut Context<Self>) {
        self.machine.dismiss_problem();
        match remedy {
            Remedy::UseOfflineModel => self.apply(
                Command::Settings(VoiceSettings {
                    engine: SttEngine::Offline,
                    ..self.settings.clone()
                }),
                cx,
            ),
            Remedy::Retry => {
                let actions = self.restart();
                self.perform(actions, cx);
            }
        }
    }

    pub fn set_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.enabled = on;
        let actions = if on {
            self.machine.turn_on(self.models_ready())
        } else {
            self.speaking = None;
            self.machine.turn_off()
        };
        if on && self.machine.heard.is_none() && self.machine.reply.is_none() {
            self.load_last_reply(cx);
        }
        self.perform(actions, cx);
    }

    /// What the agent said last time, so the popover is not empty after a
    /// relaunch.
    fn load_last_reply(&mut self, cx: &mut Context<Self>) {
        screen::fetch(
            &self.client,
            cx,
            |client| client.chat_view(ChatSurface::Supervisor, rules::CHAT_ID, None, 20),
            |this, result, cx| {
                let Ok(view) = result else { return };
                if this.machine.reply.is_none() {
                    let running = view.turn.as_ref().is_some_and(ChatTurnState::is_active);
                    this.machine.reply = rules::latest_reply(&view.entries, running)
                        .map(|(_, text)| text.to_owned());
                    cx.notify();
                }
            },
        );
    }

    /// The system starts an exchange: show `target`, ask `question`, listen
    /// for fifteen seconds. Waits its turn while one is under way; dropped
    /// while voice mode is off.
    // The events that start one arrive with a later change; this is their entry.
    #[allow(dead_code)]
    pub fn prompt(&mut self, question: &str, target: VoiceTarget, cx: &mut Context<Self>) {
        let actions = self.machine.prompt(question, target);
        self.perform(actions, cx);
    }

    pub fn set_scene(&mut self, scene: Scene) {
        self.scene = scene;
    }

    pub fn segment(&self) -> VoiceSegment {
        VoiceSegment::of(self.machine.state())
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    /// The anchored panel above the status bar's voice control.
    pub fn popover(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<[AnyElement; 2]> {
        if !self.open {
            return None;
        }
        let base = theme().base;
        let state = self.machine.state().clone();
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child("Voice mode"),
            )
            .child(
                Segmented::new("voice-mode")
                    .items(["Off", "On"])
                    .selected(usize::from(state.is_on()))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.set_enabled(*ix == 1, cx);
                    })),
            );
        let line = |label: &'static str, value: Option<&String>, empty: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(hint_text(label))
                .child(match value {
                    Some(value) => clamped(&short(value, LINE_LIMIT), 2)
                        .text_color(color(base.text))
                        .into_any_element(),
                    None => div()
                        .text_color(color(base.faint))
                        .child(empty)
                        .into_any_element(),
                })
        };
        let unavailable = match &state {
            State::Unavailable(why) => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(match why {
                        Unavailable::Downloading { .. } => Banner::neutral(why.reason()),
                        _ => Banner::warning(why.reason()),
                    })
                    .child(hint_text(why.fix())),
            ),
            _ => None,
        };
        let problem = self
            .machine
            .problem
            .clone()
            .filter(|_| unavailable.is_none())
            .map(|problem| {
                clamped(&problem, 4)
                    .text_size(text::small())
                    .text_color(color(base.amber))
            });
        let remedy = match &state {
            State::Unavailable(why) => why.remedy(),
            _ => self.machine.remedy,
        }
        .map(|remedy| {
            div().flex().child(
                Button::new("voice-remedy", remedy.label())
                    .primary()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.remedy(remedy, cx);
                    })),
            )
        });
        let panel = popover::surface_above("voice-popover")
            .w(px(340.))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(text::body())
            .child(head)
            .child(
                div()
                    .text_color(color(base.dim))
                    .child(match &state {
                        State::Off => format!(
                            "Off. Turn it on, then say “{}” and what you want.",
                            rules::WAKE_PHRASE
                        ),
                        State::Thinking(_) => rules::view::thinking_label(self.machine.route.as_ref()),
                        other => other.label(),
                    }),
            )
            .children(unavailable)
            .children(problem)
            .children(remedy)
            .child(line(
                "Last heard",
                self.machine.heard.as_ref(),
                "Nothing yet.",
            ))
            .child(line(
                "Last reply",
                self.machine.reply.as_ref(),
                "Nothing yet.",
            ))
            .children(
                self.machine
                    .answered
                    .as_ref()
                    .filter(|_| self.machine.reply.is_some())
                    .map(|via| hint_text(rules::view::answered_label(via))),
            )
            .child(
                div().flex().justify_end().child(
                    Button::new("voice-settings", "Voice settings…").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.close(cx);
                            cx.emit(ServiceEvent::OpenSettings);
                        },
                    )),
                ),
            );
        let dismiss = cx.entity().downgrade();
        Some(popover::popover_above(
            "voice-popover",
            window,
            move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.close(cx));
            },
            panel,
        ))
    }
}
