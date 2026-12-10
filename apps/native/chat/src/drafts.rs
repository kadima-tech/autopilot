use autopilot_shared::chat::{ChatRef, Drafts};
use gpui::{App, Global};

#[derive(Default)]
struct Store(Drafts);

impl Global for Store {}

pub fn get(chat: &ChatRef, cx: &App) -> Option<String> {
    cx.try_global::<Store>()
        .and_then(|store| store.0.get(chat))
        .map(str::to_owned)
}

pub fn set(chat: &ChatRef, text: &str, cx: &mut App) {
    if text.trim().is_empty() && cx.try_global::<Store>().is_none() {
        return;
    }
    cx.default_global::<Store>().0.set(chat, text);
}

pub fn sent(chat: &ChatRef, text: &str, cx: &mut App) {
    if let Some(store) = cx.try_global::<Store>() {
        if store.0.get(chat).is_some() {
            cx.global_mut::<Store>().0.sent(chat, text);
        }
    }
}
