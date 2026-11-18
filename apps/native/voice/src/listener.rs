//! The one open microphone and the thread that listens to it. Audio arrives
//! on cpal's thread, is resampled and run through the [`Pipeline`] here, and
//! what was heard is reported through a callback.

use crate::audio::{Clip, Microphone};
use crate::pipeline::{Heard, Pipeline, SpeechGate, WakeDetector};
use crate::sherpa::Resampler;
use autopilot_shared::voice::Failure;
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;

enum Message {
    Audio(Vec<f32>),
    StartCapture { after_wake: bool },
    StopCapture,
    TakeClip(Sender<Option<Clip>>),
    Stop,
}

/// Listening for the wake phrase, and capturing commands when asked.
/// Dropping it closes the microphone.
pub struct Listener {
    messages: Sender<Message>,
    thread: Option<JoinHandle<()>>,
    microphone: Option<Microphone>,
}

impl Listener {
    /// Open the microphone and start listening. Blocks until it is open, so
    /// call it off the UI thread.
    pub fn start(
        wake: Box<dyn WakeDetector>,
        gate: Box<dyn SpeechGate>,
        mut on_heard: impl FnMut(Heard) + Send + 'static,
    ) -> Result<Self, Failure> {
        let (messages, inbox) = channel::<Message>();
        let audio = messages.clone();
        let microphone = Microphone::open(move |samples| {
            let _ = audio.send(Message::Audio(samples));
        })?;
        let rate = microphone.rate;
        let thread = std::thread::spawn(move || {
            let resampler = Resampler::new(rate);
            let mut pipeline = Pipeline::new(wake, gate);
            for message in inbox {
                match message {
                    Message::Audio(samples) => {
                        for heard in pipeline.feed(&resampler.convert(samples)) {
                            on_heard(heard);
                        }
                    }
                    Message::StartCapture { after_wake } => {
                        if pipeline.start_capture(after_wake) {
                            on_heard(Heard::SpeechStarted);
                        }
                    }
                    Message::StopCapture => pipeline.stop_capture(),
                    Message::TakeClip(reply) => {
                        let _ = reply.send(pipeline.take_clip());
                    }
                    Message::Stop => break,
                }
            }
        });
        Ok(Self {
            messages,
            thread: Some(thread),
            microphone: Some(microphone),
        })
    }

    pub fn start_capture(&self, after_wake: bool) {
        let _ = self.messages.send(Message::StartCapture { after_wake });
    }

    pub fn stop_capture(&self) {
        let _ = self.messages.send(Message::StopCapture);
    }

    /// End the capture and take what it heard. Waits for the listening
    /// thread, which answers between two chunks of audio.
    pub fn take_clip(&self) -> Option<Clip> {
        let (reply, answer) = channel();
        self.messages.send(Message::TakeClip(reply)).ok()?;
        answer.recv().ok()?
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // The microphone first: its callback holds a sender into the thread.
        self.microphone = None;
        let _ = self.messages.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
