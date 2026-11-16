//! One write's progress, as the dialogs and panels that send it show it.

use autopilot_ui::Banner;
use gpui::{prelude::*, AnyElement};

/// One write's progress: pending, then the server's refusal or a note.
#[derive(Debug, Clone, Default)]
pub struct WriteStatus {
    pub busy: bool,
    pub error: Option<String>,
    pub note: Option<String>,
}

impl WriteStatus {
    pub fn start(&mut self) {
        *self = WriteStatus {
            busy: true,
            ..Default::default()
        };
    }

    pub fn banners(&self) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(note) = &self.note {
            out.push(Banner::neutral(note.clone()).into_any_element());
        }
        if let Some(error) = &self.error {
            out.push(Banner::error(error.clone()).into_any_element());
        }
        out
    }
}
