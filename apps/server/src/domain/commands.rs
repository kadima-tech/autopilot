//! Commands: the writes clients send to `POST /api/commands`. Port of the
//! matching cases of `CommandService.execute` in
//! `apps/api/src/domain/commands.ts`, one command type at a time.
//!
//! A type listed in [`PORTED`] runs here; every other type is forwarded to
//! the TypeScript API unchanged (see `routes::commands`). Payloads are parsed
//! by `autopilot_contracts::commands::parse_command`, which validates every
//! type exactly as the TypeScript schemas do.

use autopilot_contracts::commands::CommandInput;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::project_notes::{self, Step};
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::domain::{app_settings, client_devices, design_tickets, note_capture, workspace};

/// The command types this server runs.
pub const PORTED: &[&str] = &[
    "app.settings.update",
    "device.register",
    "layout.save",
    "layout.reset",
    "projectNote.create",
    "projectNote.update",
    "projectNote.shape",
    "projectNote.archive",
    "projectNote.restore",
    "projectNote.transfer",
    "projectTask.skipDesign",
    "note.capture.ack",
];

pub fn is_ported(kind: &str) -> bool {
    PORTED.contains(&kind)
}

/// `{ ok: true, result }` or `{ ok: false, error }`, as `CommandResult`.
pub fn done(result: Value) -> Value {
    json!({ "ok": true, "result": result })
}

pub fn refused(error: impl Into<String>) -> Value {
    json!({ "ok": false, "error": error.into() })
}

/// [`done`] or [`refused`] from a command's outcome.
fn answer(outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(result) => done(result),
        Err(error) => refused(error),
    }
}

/// Run one ported command. A type that is not ported is a programming error:
/// the route only calls this for [`PORTED`] types.
pub async fn execute(db: &PgPool, command: &CommandInput) -> anyhow::Result<Value> {
    Ok(match command {
        CommandInput::AppSettingsUpdate(input) => match app_settings::save_app_settings(db, input).await? {
            Ok(settings) => done(json!({ "settings": settings })),
            Err(error) => refused(error),
        },
        CommandInput::DeviceRegister(input) => answer(client_devices::register(db, input).await?.map(|device| json!({ "device": device }))),
        CommandInput::LayoutSave(input) => match workspace::save_layout(db, &input.layout, input.revision).await? {
            Ok(config) => done(json!({ "workspace": config })),
            Err(error) => refused(error),
        },
        CommandInput::LayoutReset(_) => done(json!({ "workspace": workspace::reset_layout(db).await? })),
        CommandInput::ProjectNoteCreate(input) => answer(project_notes::create(db, input).await?),
        CommandInput::ProjectNoteUpdate(input) => {
            let edit = Step::Update { title: input.title.as_deref(), body: input.body.as_deref() };
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, edit).await?)
        }
        CommandInput::ProjectNoteShape(input) => {
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, Step::Shape).await?)
        }
        CommandInput::ProjectNoteArchive(input) => {
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, Step::Archive).await?)
        }
        CommandInput::ProjectNoteRestore(input) => {
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, Step::Restore).await?)
        }
        // Answered without a `result` wrapper, as the TypeScript command did.
        CommandInput::ProjectNoteTransfer(input) => match project_notes::transfer(db, input, SETTINGS_ACTOR).await? {
            Ok(moved) => moved,
            Err(error) => refused(error),
        },
        CommandInput::ProjectTaskSkipDesign(input) => answer(design_tickets::skip_design_gate(db, input, SETTINGS_ACTOR).await?),
        CommandInput::NoteCaptureAck(input) => match note_capture::acknowledge(db, &input.capture_id).await? {
            Some(capture) => done(json!({ "capture": capture })),
            None => refused("Unknown note capture"),
        },
        other => anyhow::bail!("{} is not run by this server", other.kind()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ported_type_is_a_command_the_contracts_know() {
        for kind in PORTED {
            assert!(CommandInput::TYPES.contains(kind), "{kind}");
        }
        assert!(!is_ported("task.create"));
    }
}
