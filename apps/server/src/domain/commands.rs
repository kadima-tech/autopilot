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

use crate::domain::{app_settings, client_devices, workspace};

/// The command types this server runs.
pub const PORTED: &[&str] = &["app.settings.update", "device.register", "layout.save", "layout.reset"];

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

/// Run one ported command. A type that is not ported is a programming error:
/// the route only calls this for [`PORTED`] types.
pub async fn execute(db: &PgPool, command: &CommandInput) -> anyhow::Result<Value> {
    Ok(match command {
        CommandInput::AppSettingsUpdate(input) => match app_settings::save_app_settings(db, input).await? {
            Ok(settings) => done(json!({ "settings": settings })),
            Err(error) => refused(error),
        },
        CommandInput::DeviceRegister(input) => match client_devices::register(db, input).await? {
            Ok(device) => done(json!({ "device": device })),
            Err(error) => refused(error),
        },
        CommandInput::LayoutSave(input) => match workspace::save_layout(db, &input.layout, input.revision).await? {
            Ok(config) => done(json!({ "workspace": config })),
            Err(error) => refused(error),
        },
        CommandInput::LayoutReset(_) => done(json!({ "workspace": workspace::reset_layout(db).await? })),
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
