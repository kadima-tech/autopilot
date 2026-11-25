//! The wording around a Jev key: the install-wide one (Settings › Harness
//! defaults), what Settings › Voice says about it, and where a project's
//! routing gets its key from.

use crate::api::JevRouting;
use autopilot_contracts::views::{InstallJevView, JevKeySource};

pub const FIELD_LABEL: &str = "Jev API key";

pub const INSTALL_TITLE: &str = "Jev routing key";
pub const INSTALL_USES: &str = "One key for the whole install. It chooses the model automatically for projects that have no Jev key of their own, and gives fast answers in voice mode.";
pub const INSTALL_FIELD_HINT: &str = "Kept on the control plane and never shown again. A project's own key, in its Harnesses tab, is used instead for that project.";

/// What a save and a removal say once they are done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notes {
    pub saved: &'static str,
    pub removed: &'static str,
}

pub const INSTALL_NOTES: Notes = Notes {
    saved: "Jev key saved for this install.",
    removed: "Jev key removed. Projects without a key of their own start on the harness default, and spoken commands that are not exact go to the voice agent.",
};

pub const PROJECT_FIELD_HINT: &str = "Stored in this project's credential store; never shown in prompts, logs or errors. Remove it to revoke routing.";

pub const PROJECT_NOTES: Notes = Notes {
    saved: "Jev key saved for this project.",
    removed: "Jev key removed; routing falls back safely.",
};

pub fn tag(configured: bool) -> &'static str {
    if configured {
        "configured"
    } else {
        "not configured"
    }
}

/// Only a key saved in Settings can be removed there; the environment's cannot.
pub fn install_removable(jev: &InstallJevView) -> bool {
    jev.source == Some(JevKeySource::Install)
}

/// Settings › Harness defaults: whether there is an install-wide key, and from where.
pub fn install_line(jev: &InstallJevView) -> &'static str {
    match (jev.configured, jev.source) {
        (true, Some(JevKeySource::Environment)) => "Configured from JEV_API_KEY on the control plane. A key saved here replaces it.",
        (true, _) => "Configured with the key saved here.",
        (false, _) => "Not set. Projects without a key of their own start tasks on the harness default, and voice mode sends everything but exact commands to the voice agent.",
    }
}

/// Settings › Voice: whether spoken commands can be answered through Jev.
pub fn voice_line(jev: &InstallJevView) -> &'static str {
    if jev.configured {
        "Fast answers use the Jev routing key — set."
    } else {
        "Fast answers use the Jev routing key — not set, so every command that is not exact goes to the full agent."
    }
}

/// Only the project's own key can be removed from the project.
pub fn project_removable(jev: &JevRouting) -> bool {
    jev.configured && jev.source.as_deref() == Some("project")
}

/// A project's routing panel: which key its routing uses.
pub fn project_line(jev: &JevRouting) -> String {
    if !jev.configured {
        return "Not configured. Tasks still start on the harness default, and the fallback is recorded.".to_owned();
    }
    let from = match jev.source.as_deref() {
        Some("project") => "Using this project's own key.",
        Some("install") => "Using the install-wide key from Settings → Harness defaults.",
        Some("environment") => "Using JEV_API_KEY from the control plane.",
        _ => "Configured.",
    };
    format!(
        "{from} Model {}; falls back after {} ms.",
        jev.model, jev.timeout_ms
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn install(value: Value) -> InstallJevView {
        serde_json::from_value(value).unwrap()
    }

    fn project(value: Value) -> JevRouting {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn the_install_line_says_where_the_key_comes_from() {
        let saved = install(json!({ "configured": true, "source": "install" }));
        let env = install(json!({ "configured": true, "source": "environment" }));
        let none = install(json!({ "configured": false, "source": null }));
        assert!(install_line(&saved).starts_with("Configured with the key saved here"));
        assert!(install_line(&env).contains("JEV_API_KEY"));
        assert!(install_line(&none).starts_with("Not set"));
        assert!(install_removable(&saved));
        assert!(!install_removable(&env));
        assert!(!install_removable(&none));
    }

    #[test]
    fn the_voice_line_says_whether_fast_answers_are_on() {
        assert_eq!(
            voice_line(&install(
                json!({ "configured": true, "source": "environment" })
            )),
            "Fast answers use the Jev routing key — set."
        );
        assert!(
            voice_line(&install(json!({ "configured": false, "source": null })))
                .contains("— not set, so every command that is not exact goes to the full agent")
        );
    }

    #[test]
    fn a_project_says_which_key_its_routing_uses() {
        let with = |source: &str| {
            project(
                json!({ "configured": true, "source": source, "model": "jev-1", "timeoutMs": 2500 }),
            )
        };
        assert_eq!(
            project_line(&with("install")),
            "Using the install-wide key from Settings → Harness defaults. Model jev-1; falls back after 2500 ms."
        );
        assert!(project_line(&with("project")).starts_with("Using this project's own key."));
        assert!(project_line(&with("environment")).starts_with("Using JEV_API_KEY"));
        assert!(
            project_line(&project(json!({ "configured": false }))).starts_with("Not configured")
        );
    }

    #[test]
    fn only_a_projects_own_key_is_removed_from_the_project() {
        assert!(project_removable(&project(
            json!({ "configured": true, "source": "project" })
        )));
        assert!(!project_removable(&project(
            json!({ "configured": true, "source": "install" })
        )));
        assert!(!project_removable(&project(json!({ "configured": false }))));
    }
}
