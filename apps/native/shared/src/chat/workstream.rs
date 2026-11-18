//! The workstream chat's composer, the contracts' `WORKSTREAM_COMPOSER`.

use super::{ComposerPlaceholder, ComposerSpec};

pub fn workstream_composer() -> ComposerSpec {
    ComposerSpec {
        attachments: true,
        queue_while_running: true,
        interrupt: true,
        stop: true,
        harness_picker: false,
        placeholder: ComposerPlaceholder {
            idle: "Message the agent…".to_owned(),
            running: "Steer this run — sent when the current turn ends…".to_owned(),
            locked: "This workstream is read-only.".to_owned(),
        },
    }
}
