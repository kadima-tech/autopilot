//! A crate of its own so `sherpa-onnx` (a 100 MB static library) and `cpal` stay out of the chat, the plugins and their tests.

pub mod audio;
pub mod listener;
pub mod pipeline;
pub mod sherpa;
pub mod stt;
pub mod tts;
