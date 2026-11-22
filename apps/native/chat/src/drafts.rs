//! The app-wide home of unsent composer text ([`Drafts`]), so a chat view
//! that is rebuilt, or shown again after another screen, starts with the
//! draft its conversation had. Every composer is a `ChatView`, which is the
//! only user of this module.

use autopilot_shared::chat::{ChatRef, Drafts};
use gpui::{App, Global};

#[derive(Default)]
struct Store(Drafts);

impl Global for Store {}

/// The unsent text for `chat`.
pub fn get(chat: &ChatRef, cx: &App) -> Option<String> {
    cx.try_global::<Store>()
        .and_then(|store| store.0.get(chat))
        .map(str::to_owned)
}

/// Keep `text` as `chat`'s draft.
pub fn set(chat: &ChatRef, text: &str, cx: &mut App) {
    if text.trim().is_empty() && cx.try_global::<Store>().is_none() {
        return;
    }
    cx.default_global::<Store>().0.set(chat, text);
}

/// `text` was sent to `chat`.
pub fn sent(chat: &ChatRef, text: &str, cx: &mut App) {
    if let Some(store) = cx.try_global::<Store>() {
        if store.0.get(chat).is_some() {
            cx.global_mut::<Store>().0.sent(chat, text);
        }
    }
}
