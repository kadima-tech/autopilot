//! Voice mode's engines: everything that touches a device, a model or
//! another process. The lifecycle, the wording and the model manifest are
//! `autopilot_shared::voice`; this crate only does the work it asks for.
//!
//! It is a crate of its own so that `sherpa-onnx` (a 100 MB static library to
//! link) and `cpal` are built once and stay out of the chat, the plugins and
//! their tests; only the app's host crate depends on it.
//!
//! - [`audio`]: the microphone and a recorded [`audio::Clip`].
//! - [`pipeline`]: what every chunk of audio goes through, behind the
//!   [`pipeline::WakeDetector`] and [`pipeline::SpeechGate`] traits.
//! - [`sherpa`]: those two traits, and speech to text, on the downloaded models.
//! - [`listener`]: the open microphone feeding the pipeline on its own thread.
//! - [`stt`]: [`stt::SpeechToText`] and its engines.
//! - [`tts`]: [`tts::TextToSpeech`] through `say`.

pub mod audio;
pub mod listener;
pub mod pipeline;
pub mod sherpa;
pub mod stt;
pub mod tts;
