//! The sidebar's Runtimes and Harnesses sections: ports of
//! `HarnessInstanceRow` and `harnessLoginCommand` from the former workbench.

use crate::api::{Harness, Runtime};
use crate::present::{plural, Tone};

/// One harness instance row. A harness with several instances is grouped
/// under its name (`grouped`), as the web does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessRow {
    pub harness_id: String,
    pub title: String,
    /// `ready`, `broken` or anything else (dim).
    pub status: String,
    pub plan: Option<String>,
    pub needs_sign_in: bool,
    /// The command that signs this instance in, while it needs one.
    pub login_command: Option<String>,
    pub meta: String,
    /// Models the harness reports; `None` when the runtime predates discovery.
    pub models: Option<usize>,
    /// The first row of a harness with several instances carries its name.
    pub group: Option<(String, usize)>,
}

/// A harness's dot from its install status, as the web's harness rows colour it.
pub fn harness_tone(status: &str) -> Tone {
    match status {
        "ready" => Tone::Green,
        "broken" => Tone::Amber,
        _ => Tone::Faint,
    }
}

/// Rows for the installed harnesses, and (instances, needing sign-in).
pub fn harness_rows(harnesses: &[Harness]) -> (Vec<HarnessRow>, usize, usize) {
    let mut rows = Vec::new();
    let (mut instances, mut sign_in) = (0, 0);
    for harness in harnesses.iter().filter(|h| h.installed) {
        let grouped = harness.instances.len() > 1;
        instances += harness.instances.len();
        for (ix, instance) in harness.instances.iter().enumerate() {
            let needs = instance.usage.needs_sign_in();
            sign_in += usize::from(needs);
            let version = harness.version.as_ref().map(|v| format!("v{v}"));
            let meta = [
                (!grouped && instance.name != "Default").then(|| instance.name.clone()),
                instance.account.clone(),
                instance.account.is_none().then_some(version).flatten(),
                (harness.status == "broken").then(|| "broken install".to_owned()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            rows.push(HarnessRow {
                harness_id: harness.id.clone(),
                title: if grouped {
                    instance.name.clone()
                } else {
                    harness.name.clone()
                },
                status: harness.status.clone(),
                plan: instance.usage.plan_label().map(str::to_owned),
                needs_sign_in: needs,
                login_command: needs
                    .then(|| login_command(harness, instance.config_path.as_deref()))
                    .flatten(),
                meta,
                models: harness.models.as_ref().map(|catalog| catalog.models.len()),
                group: (grouped && ix == 0)
                    .then(|| (harness.name.clone(), harness.instances.len())),
            });
        }
    }
    (rows, instances, sign_in)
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

/// A runtime's second line: host and platform, then its active runs.
pub fn runtime_detail(runtime: &Runtime) -> String {
    let platform = [runtime.os.as_deref(), runtime.arch.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("/");
    let mut parts: Vec<String> = Vec::new();
    if let Some(host) = runtime.host.as_ref().filter(|host| !host.is_empty()) {
        parts.push(host.clone());
    }
    if !platform.is_empty() {
        parts.push(platform);
    }
    parts.push(match runtime.active_runs {
        0 => "idle".to_owned(),
        1 => "1 active run".to_owned(),
        n => format!("{n} active runs"),
    });
    parts.join(" · ")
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

    fn harnesses() -> Vec<Harness> {
        serde_json::from_value(json!([
            { "id": "claude", "name": "Claude Code", "installed": true, "status": "ready", "version": "2.1",
              "models": { "status": "ok", "models": [{ "id": "a" }, { "id": "b" }] },
              "definition": { "id": "claude", "name": "Claude Code",
                              "localLogin": { "command": "claude /login", "homeEnv": "CLAUDE_CONFIG_DIR" } },
              "instances": [
                { "id": "i1", "harnessId": "claude", "name": "Default", "account": "me@x.io",
                  "usage": { "status": "ok", "plan": "Max" } },
                { "id": "i2", "harnessId": "claude", "name": "Work", "configPath": "/Users/me/My Claude",
                  "usage": { "status": "unavailable", "detail": "OAuth token expired" } }
              ] },
            { "id": "codex", "name": "Codex CLI", "installed": true, "status": "broken", "version": "0.9",
              "instances": [{ "id": "i3", "harnessId": "codex", "name": "Default",
                              "usage": { "status": "ok", "subscription": "plus" } }] },
            { "id": "grok", "name": "Grok", "installed": false, "instances": [{ "id": "i4", "name": "Default" }] }
        ]))
        .unwrap()
    }

    #[test]
    fn harness_rows_follow_the_web_sidebar() {
        let (rows, instances, sign_in) = harness_rows(&harnesses());
        assert_eq!((rows.len(), instances, sign_in), (3, 3, 1));
        assert_eq!(rows[0].group, Some(("Claude Code".into(), 2)));
        assert_eq!(rows[0].title, "Default");
        assert_eq!(rows[0].meta, "me@x.io");
        assert_eq!(rows[0].plan.as_deref(), Some("Max"));
        assert_eq!(rows[0].models, Some(2));
        assert!(rows[1].needs_sign_in);
        assert_eq!(
            rows[1].login_command.as_deref(),
            Some("CLAUDE_CONFIG_DIR='/Users/me/My Claude' claude /login")
        );
        assert_eq!(rows[1].meta, "v2.1");
        assert_eq!(rows[2].title, "Codex CLI");
        assert_eq!(rows[2].meta, "v0.9 · broken install");
        assert_eq!(rows[2].plan.as_deref(), Some("plus"));
        assert_eq!(rows[2].models, None);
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
    fn runtimes_read_like_the_status_bar() {
        let runtimes: Vec<Runtime> = serde_json::from_value(json!([
            { "id": "rt1", "name": "laptop", "host": "mbp", "os": "darwin", "arch": "arm64", "status": "online", "activeRuns": 2 },
            { "id": "rt2", "name": "ci", "status": "offline" }
        ]))
        .unwrap();
        assert_eq!(
            runtime_detail(&runtimes[0]),
            "mbp · darwin/arm64 · 2 active runs"
        );
        assert_eq!(runtime_detail(&runtimes[1]), "idle");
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
