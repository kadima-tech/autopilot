//! The harness and model a user explicitly chose for one chat, kept per chat
//! on disk so that finishing a turn, a refresh, reopening the chat or
//! restarting the app never swaps it for another. A chat with no entry is
//! left to its surface's default routing; nothing here falls back.

use super::selection::{HarnessSelection, InstanceChoice};
use crate::chat::ChatRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "chat-harness-choices.json";
/// Past this many chats the least recently chosen is forgotten.
pub const MAX_CHATS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    choice: InstanceChoice,
    #[serde(default)]
    model: String,
    /// When it was chosen (ms), to forget the oldest first.
    #[serde(default)]
    at: u64,
}

/// Explicit harness choices by chat.
pub struct ChosenHarnesses {
    file: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, Entry>>,
}

fn key(chat: &ChatRef) -> String {
    let surface = serde_json::to_value(chat.surface)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    format!("{surface}:{}", chat.id)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl ChosenHarnesses {
    /// The choices kept in `file` (memory only without one). An unreadable
    /// file is an empty store.
    pub fn at(file: Option<PathBuf>) -> Self {
        let entries = file
            .as_ref()
            .and_then(|file| std::fs::read_to_string(file).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            file,
            entries: Mutex::new(entries),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What the user chose for `chat`, if they ever did.
    pub fn get(&self, chat: &ChatRef) -> Option<HarnessSelection> {
        self.lock()
            .get(&key(chat))
            .map(|entry| HarnessSelection::new(entry.choice.clone(), entry.model.clone()))
    }

    /// Keep an explicit choice for `chat`; it replaces the one before.
    pub fn set(&self, chat: &ChatRef, selection: &HarnessSelection) {
        let text = {
            let mut entries = self.lock();
            entries.insert(
                key(chat),
                Entry {
                    choice: selection.choice.clone(),
                    model: selection.model.clone(),
                    at: now_ms(),
                },
            );
            while entries.len() > MAX_CHATS {
                let Some(oldest) = entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.at)
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                entries.remove(&oldest);
            }
            serde_json::to_vec_pretty(&*entries).unwrap_or_default()
        };
        if let Some(file) = &self.file {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = file.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(tmp, file);
            }
        }
    }
}

/// The app's store, in the local state directory the host set
/// ([`crate::read_cache::set_dir`]).
pub fn chosen_harnesses() -> &'static ChosenHarnesses {
    static STORE: OnceLock<ChosenHarnesses> = OnceLock::new();
    STORE.get_or_init(|| ChosenHarnesses::at(crate::read_cache::dir().map(|dir| dir.join(FILE))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatSurface;

    fn chat(surface: ChatSurface, id: &str) -> ChatRef {
        ChatRef {
            surface,
            id: id.to_owned(),
        }
    }

    #[test]
    fn a_choice_survives_a_restart_and_stays_with_its_chat() {
        let dir = std::env::temp_dir().join(format!("chosen-{}-{}", std::process::id(), now_ms()));
        let file = dir.join(FILE);
        let pm = chat(ChatSurface::Planning, "pc_1");
        let claude = HarnessSelection::new(InstanceChoice::Instance("claude:work".into()), "opus");
        ChosenHarnesses::at(Some(file.clone())).set(&pm, &claude);

        let reopened = ChosenHarnesses::at(Some(file.clone()));
        assert_eq!(reopened.get(&pm), Some(claude));
        assert_eq!(reopened.get(&chat(ChatSurface::Planning, "pc_2")), None);
        assert_eq!(
            reopened.get(&chat(ChatSurface::Breakout, "pc_1")),
            None,
            "another surface's chat with the same id is another chat"
        );

        // An explicit change replaces it and is what the next start reads.
        let codex = HarnessSelection::new(InstanceChoice::Instance("codex".into()), "default");
        reopened.set(&pm, &codex);
        assert_eq!(ChosenHarnesses::at(Some(file)).get(&pm), Some(codex));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn choosing_the_project_default_is_kept_too() {
        let store = ChosenHarnesses::at(None);
        let pm = chat(ChatSurface::Planning, "pc_1");
        store.set(&pm, &HarnessSelection::default());
        assert_eq!(store.get(&pm), Some(HarnessSelection::default()));
    }

    #[test]
    fn the_oldest_choice_goes_past_the_bound() {
        let store = ChosenHarnesses::at(None);
        for n in 0..MAX_CHATS {
            store.set(
                &chat(ChatSurface::Planning, &format!("pc_{n}")),
                &HarnessSelection::default(),
            );
            // Distinct times, so "oldest" is well defined.
            store
                .lock()
                .get_mut(&format!("planning:pc_{n}"))
                .unwrap()
                .at = n as u64;
        }
        assert_eq!(store.lock().len(), MAX_CHATS);
        store.set(
            &chat(ChatSurface::Planning, "new"),
            &HarnessSelection::default(),
        );
        assert_eq!(store.lock().len(), MAX_CHATS);
        assert_eq!(store.get(&chat(ChatSurface::Planning, "pc_0")), None);
        assert!(store.get(&chat(ChatSurface::Planning, "pc_1")).is_some());
    }
}
