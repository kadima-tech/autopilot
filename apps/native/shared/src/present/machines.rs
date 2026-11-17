//! Harness and runtime presentation shared by the surfaces that still show
//! them: login commands, runtime status and runtime approval.

use crate::api::Runtime;
use crate::present::{plural, Tone};

/// A harness's dot from its install status, as the usage popover colours it.
pub fn harness_tone(status: &str) -> Tone {
    match status {
        "ready" => Tone::Green,
        "broken" => Tone::Amber,
        _ => Tone::Faint,
    }
}

/// `harnessLoginCommand`: scoped to the instance's config directory when
/// it has one; `None` when the harness has no known login command.
pub fn login_command(harness: &crate::api::Harness, config_path: Option<&str>) -> Option<String> {
    // The harness declares its own login command and the variable that scopes it.
    let login = harness.definition.as_ref()?.local_login.as_ref()?;
    let (command, env) = (login.command.as_str(), login.home_env.as_str());
    Some(match config_path {
        Some(path) => format!("{env}={} {command}", shell_quote(path)),
        None => command.to_owned(),
    })
}

/// Quote a path for a POSIX shell, leaving ordinary paths untouched.
pub fn shell_quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

/// `N runtime(s) online`, the status bar's wording.
pub fn runtimes_online(runtimes: &[Runtime]) -> String {
    let online = runtimes.iter().filter(|r| r.is_online()).count();
    format!("{online} runtime{} online", plural(online))
}

/// The fingerprint as the approval screen shows it; an explicit absence is
/// better than an empty cell for a runtime that has not presented a key.
pub fn runtime_fingerprint(runtime: &Runtime) -> &str {
    runtime
        .fingerprint
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("No key presented")
}

/// The approval tone: pending needs the user, rejected/removed are red, and an
/// approved runtime is live.
pub fn runtime_approval_tone(runtime: &Runtime) -> Tone {
    match runtime.approval() {
        crate::runtime_identity::RuntimeApprovalState::Pending => Tone::Amber,
        crate::runtime_identity::RuntimeApprovalState::Approved => Tone::Green,
        crate::runtime_identity::RuntimeApprovalState::Rejected => Tone::Red,
        crate::runtime_identity::RuntimeApprovalState::Removed => Tone::Faint,
    }
}

/// The approval state's one-line explanation, including who and when.
pub fn runtime_approval_detail(runtime: &Runtime) -> String {
    use crate::runtime_identity::RuntimeApprovalState;
    match runtime.approval() {
        RuntimeApprovalState::Pending => {
            "Waiting for approval in this app. It is connected but receives no leases.".to_owned()
        }
        RuntimeApprovalState::Approved => match (&runtime.approved_by, &runtime.approved_at) {
            (Some(by), Some(at)) => format!("Approved by {by} · {at}"),
            (Some(by), None) => format!("Approved by {by}"),
            (None, Some(at)) => format!("Approved · {at}"),
            (None, None) => "Approved".to_owned(),
        },
        RuntimeApprovalState::Rejected => match &runtime.rejected_at {
            Some(at) => format!("Rejected · {at}. This key is refused on reconnect."),
            None => "Rejected. This key is refused on reconnect.".to_owned(),
        },
        RuntimeApprovalState::Removed => {
            "Removed. It receives no leases and must be approved again to return.".to_owned()
        }
    }
}

/// The visible notice when a known id came back with a different key.
pub fn runtime_key_changed_notice(runtime: &Runtime) -> Option<String> {
    runtime.key_changed_at.as_ref().map(|at| {
        format!(
            "This runtime presented a different key on {at}. It is a new device: the previous approval does not carry over."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn harness_tone_follows_the_install_status() {
        assert_eq!(harness_tone("ready"), Tone::Green);
        assert_eq!(harness_tone("broken"), Tone::Amber);
        assert_eq!(harness_tone("missing"), Tone::Faint);
    }

    #[test]
    fn login_commands_quote_only_when_needed() {
        let declared = |command: Option<(&str, &str)>| crate::api::Harness {
            definition: Some(crate::harness::definition::HarnessDefinition {
                local_login: command.map(|(command, home_env)| {
                    crate::harness::definition::LocalLogin {
                        command: command.into(),
                        home_env: home_env.into(),
                    }
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            login_command(&declared(Some(("codex login", "CODEX_HOME"))), None).as_deref(),
            Some("codex login")
        );
        assert_eq!(
            login_command(
                &declared(Some(("grok login", "GROK_HOME"))),
                Some("/h/.grok")
            )
            .as_deref(),
            Some("GROK_HOME=/h/.grok grok login")
        );
        assert_eq!(login_command(&declared(None), None), None);
        assert_eq!(
            login_command(&crate::api::Harness::default(), None),
            None,
            "an older API serves no definition"
        );
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn runtimes_online_reads_like_the_status_bar() {
        let runtimes: Vec<Runtime> = serde_json::from_value(json!([
            { "id": "rt1", "name": "laptop", "status": "online" },
            { "id": "rt2", "name": "ci", "status": "offline" }
        ]))
        .unwrap();
        assert_eq!(runtimes_online(&runtimes), "1 runtime online");
        assert_eq!(runtimes_online(&[]), "0 runtimes online");
    }

    #[test]
    fn runtime_approval_reads_without_recomputing_the_fingerprint() {
        let runtimes: Vec<Runtime> = serde_json::from_value(json!([
            { "id": "rt_pending", "name": "pending", "status": "online",
              "fingerprint": "rtfp-E805-33A1-553B-90EF-3A88", "approvalState": "pending" },
            { "id": "rt_ok", "name": "approved", "status": "online",
              "fingerprint": "rtfp-2E80-1838-CE70-A312-9C01", "approvalState": "approved",
              "approvedBy": "local-user", "approvedAt": "2025-01-02T03:04:05.000Z" },
            { "id": "rt_changed", "name": "changed", "status": "online",
              "fingerprint": "rtfp-E805-33A1-553B-90EF-3A88", "approvalState": "pending",
              "keyChangedAt": "2025-01-03T00:00:00.000Z" }
        ]))
        .unwrap();
        assert!(runtimes[0].is_pending());
        assert_eq!(
            runtime_fingerprint(&runtimes[0]),
            "rtfp-E805-33A1-553B-90EF-3A88"
        );
        assert_eq!(
            runtime_approval_detail(&runtimes[0]),
            "Waiting for approval in this app. It is connected but receives no leases."
        );
        assert_eq!(runtime_approval_tone(&runtimes[0]), Tone::Amber);
        assert!(runtime_key_changed_notice(&runtimes[0]).is_none());
        assert_eq!(runtime_approval_tone(&runtimes[1]), Tone::Green);
        assert_eq!(
            runtime_approval_detail(&runtimes[1]),
            "Approved by local-user · 2025-01-02T03:04:05.000Z"
        );
        assert!(runtimes[2].key_changed());
        assert!(runtime_key_changed_notice(&runtimes[2])
            .unwrap()
            .contains("new device"));
        assert_eq!(runtime_fingerprint(&Runtime::default()), "No key presented");
    }
}
