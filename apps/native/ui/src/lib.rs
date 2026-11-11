//! Autopilot's native component library (GPUI).
//!
//! Every native surface builds from these pieces so a button, a pill or a
//! focused field looks and behaves the same everywhere, and matches the web
//! workbench (`DESIGN.md`). Components are builders in GPUI's own style:
//! `Button::new(id, "Approve").primary().pending(busy).on_click(…)`.
//!
//! - [`theme`]: colours, radii and the type scale; the only place a colour
//!   literal lives. Built on `autopilot_shared::theme`.
//! - Elements: [`Button`], [`Pill`], [`Tag`], [`mono`], [`EmptyNote`].
//! - [`TextInput`]: a single-line field entity (IME, selection, clipboard).
//! - [`markdown`]: agent Markdown laid out as elements.
//! - [`harness`]: window capture and synthetic input for end-to-end checks.
//!
//! Call [`init`] once at startup to register key bindings.

pub mod badge;
pub mod button;
pub mod empty_note;
pub mod harness;
pub mod markdown;
pub mod text_input;
pub mod theme;

pub use badge::{mono, Mono, Pill, Tag};
pub use button::{pending_label, Button, ButtonVariant};
pub use empty_note::EmptyNote;
pub use text_input::{InputEvent, TextInput};
pub use theme::{color, theme, Theme};

/// Register the library's key bindings.
pub fn init(cx: &mut gpui::App) {
    cx.bind_keys(text_input::bindings());
}
