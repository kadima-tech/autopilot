//! What a workstream may read and write across the system, set per workstream type.

use indexmap::IndexMap;
use serde_json::Value;

use crate::restricted_operations::{shell_restriction, shell_writes_files, RunRole, RunScope};
use crate::tool_approval::tool_approval_subject;
use crate::view;
use crate::views::WorkstreamKind;

/// A part of the system a running workstream reaches through Autopilot.
#[crate::contract(rename_all = "camelCase")]
pub enum PermissionArea {
    Repositories,
    Memory,
    Tools,
    Environments,
    Investigation,
    Credentials,
    Desktop,
}

/// Whether the workstream takes from an area or changes it.
#[crate::contract]
pub enum PermissionAccess {
    Read,
    Write,
}

/// What an area allows when it has no setting of its own: `allow` is a deny-list, `deny` an allow-list.
#[crate::contract]
pub enum PermissionDefault {
    Allow,
    Deny,
}

/// An area's read and write settings; `true` allows, `false` denies, absent follows the type's default.
#[view]
#[derive(Default)]
pub struct AreaPermission {
    #[contract(optional)]
    pub read: Option<bool>,
    #[contract(optional)]
    pub write: Option<bool>,
}

/// One workstream type's permissions.
#[view]
#[derive(Default)]
pub struct KindPermissions {
    /// What an area without its own setting gets; absent means `allow`.
    #[contract(optional)]
    pub default: Option<PermissionDefault>,
    /// Per area, keyed by the area's wire name.
    #[contract(optional)]
    pub areas: Option<IndexMap<String, AreaPermission>>,
}

/// Per workstream type, keyed by the type's wire name; a type that is absent allows everything.
pub type WorkstreamPermissions = IndexMap<String, KindPermissions>;

/// Where an effective permission comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionSource {
    Area,
    Default,
    Unchanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    pub source: PermissionSource,
}

impl PermissionArea {
    pub const fn label(self) -> &'static str {
        match self {
            PermissionArea::Repositories => "Repositories",
            PermissionArea::Memory => "Memory",
            PermissionArea::Tools => "Tools",
            PermissionArea::Environments => "Environments",
            PermissionArea::Investigation => "Investigation",
            PermissionArea::Credentials => "Credentials",
            PermissionArea::Desktop => "Virtual desktop",
        }
    }

    pub const fn summary(self) -> &'static str {
        match self {
            PermissionArea::Repositories => "Read: fetch the forge credential to clone and fetch. Write: open a pull request, switch repository.",
            PermissionArea::Memory => "Read: project memory placed in the run's brief. Write: propose a memory.",
            PermissionArea::Tools => "The shared tool library and the agent's own tool calls. A shell command a read-only run may make (a check, a build, inspection) reads; any other call writes.",
            PermissionArea::Environments => "Read: environments through a retained grant. Write: propose access or request a write.",
            PermissionArea::Investigation => "Read: list targets, read files and logs, watch. Write: request access, run commands, record notes.",
            PermissionArea::Credentials => "Write: ask for a project credential in a file.",
            PermissionArea::Desktop => "Read: screenshots and status. Write: start, click, type, run commands.",
        }
    }
}

impl PermissionAccess {
    pub const fn label(self) -> &'static str {
        match self {
            PermissionAccess::Read => "Read",
            PermissionAccess::Write => "Write",
        }
    }
}

impl PermissionDefault {
    pub const fn label(self) -> &'static str {
        match self {
            PermissionDefault::Allow => "Allowed unless denied",
            PermissionDefault::Deny => "Denied unless allowed",
        }
    }

    pub const fn allowed(self) -> bool {
        matches!(self, PermissionDefault::Allow)
    }

    pub const fn toggled(self) -> Self {
        match self {
            PermissionDefault::Allow => PermissionDefault::Deny,
            PermissionDefault::Deny => PermissionDefault::Allow,
        }
    }
}

/// The permission a setting names, for a type that has none stored: everything is allowed.
pub fn decide(settings: Option<&WorkstreamPermissions>, kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess) -> Decision {
    let Some(stored) = settings.and_then(|settings| settings.get(kind.as_str())) else {
        return Decision { allowed: true, source: PermissionSource::Unchanged };
    };
    let own = stored.areas.as_ref().and_then(|areas| areas.get(area.as_str())).and_then(|grant| match access {
        PermissionAccess::Read => grant.read,
        PermissionAccess::Write => grant.write,
    });
    match own {
        Some(allowed) => Decision { allowed, source: PermissionSource::Area },
        None => Decision { allowed: stored.default.is_none_or(PermissionDefault::allowed), source: PermissionSource::Default },
    }
}

/// The refusal a blocked action carries: which permission blocked it and where it is changed.
pub fn refusal(kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess) -> String {
    format!(
        "Blocked by the {} workstream permission {}.{}: {} workstreams may not {} {}. Change it in Settings → Access.",
        kind.label(),
        area.as_str(),
        access.as_str(),
        kind.label(),
        match access {
            PermissionAccess::Read => "read",
            PermissionAccess::Write => "write",
        },
        area.label().to_lowercase(),
    )
}

/// Sets one area's read or write in `settings`, dropping an entry that no longer differs from the type's default.
pub fn set_area(settings: &mut WorkstreamPermissions, kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess, allowed: Option<bool>) {
    let stored = settings.entry(kind.as_str().to_owned()).or_default();
    let areas = stored.areas.get_or_insert_with(IndexMap::new);
    let grant = areas.entry(area.as_str().to_owned()).or_default();
    match access {
        PermissionAccess::Read => grant.read = allowed,
        PermissionAccess::Write => grant.write = allowed,
    }
    if grant.read.is_none() && grant.write.is_none() {
        areas.shift_remove(area.as_str());
    }
    tidy(settings, kind);
}

/// Sets a type's default and clears its area settings, so the default applies to every area.
pub fn set_default(settings: &mut WorkstreamPermissions, kind: WorkstreamKind, default: PermissionDefault) {
    let stored = settings.entry(kind.as_str().to_owned()).or_default();
    stored.default = Some(default);
    stored.areas = None;
    tidy(settings, kind);
}

fn tidy(settings: &mut WorkstreamPermissions, kind: WorkstreamKind) {
    let Some(stored) = settings.get_mut(kind.as_str()) else { return };
    if stored.default == Some(PermissionDefault::Allow) {
        stored.default = None;
    }
    if stored.areas.as_ref().is_some_and(IndexMap::is_empty) {
        stored.areas = None;
    }
    if stored.default.is_none() && stored.areas.is_none() {
        settings.shift_remove(kind.as_str());
    }
}

/// The permission an agent tool call needs, from the route it calls; `None` for a route that only reports on the run itself.
pub fn route_requirement(path: &str, body: &Value) -> Option<(PermissionArea, PermissionAccess)> {
    use PermissionAccess::{Read, Write};
    use PermissionArea::{Credentials, Desktop, Environments, Investigation, Memory, Repositories};
    let rest = path.strip_prefix("/api/agent/tools")?.trim_start_matches('/');
    let (head, tail) = rest.split_once('/').unwrap_or((rest, ""));
    match head {
        "" => {
            let name = body.get("tool").filter(|tool| !tool.is_null()).or_else(|| body.get("name")).and_then(Value::as_str).unwrap_or("open_pull_request");
            matches!(name, "open_pull_request" | "open_change" | "open_pr" | "create_pull_request").then_some((Repositories, Write))
        }
        "open-change" | "open-pull-request" | "open-pr" | "pr" | "repo-switch" => Some((Repositories, Write)),
        "forge-access" => Some((Repositories, Read)),
        "memory-candidate" | "memory" => Some((Memory, Write)),
        "access" => Some((Environments, if tail == "read" { Read } else { Write })),
        "investigate" => Some((Investigation, if matches!(tail, "targets" | "read" | "watch" | "output" | "stop" | "status") { Read } else { Write })),
        "approval" if tail.is_empty() => Some((PermissionArea::Tools, approval_access(body))),
        "credential-file" => Some((Credentials, Write)),
        "desktop" => Some((Desktop, if matches!(tail, "screenshot" | "status") { Read } else { Write })),
        _ => None,
    }
}

/// An agent's own shell command reads when a read-only run may make it and it names no file it writes; any other call writes.
pub fn approval_access(body: &Value) -> PermissionAccess {
    let tool = body.get("tool").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let input = body.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
    let subject = tool_approval_subject(tool, &input);
    let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
    let scope = RunScope { role: RunRole::ReadOnly, ..RunScope::default() };
    if !subject.segments.is_empty() && subject.intercept.is_none() && shell_restriction(command, &scope).is_none() && !shell_writes_files(command) {
        PermissionAccess::Read
    } else {
        PermissionAccess::Write
    }
}

/// A library tool reads when its permission scope says so, and otherwise writes.
pub fn tool_access(permission: &str) -> PermissionAccess {
    if permission.ends_with(":read") {
        PermissionAccess::Read
    } else {
        PermissionAccess::Write
    }
}

/// Validates a saved setting: known types and areas, and a boolean for each read and write.
pub fn parse_workstream_permissions(value: &Value) -> Result<WorkstreamPermissions, String> {
    let Some(object) = value.as_object() else {
        return Err("workstreamPermissions must be an object".to_string());
    };
    let mut parsed = WorkstreamPermissions::new();
    for (kind, stored) in object {
        if WorkstreamKind::from_wire(kind).is_none() {
            return Err(format!("Unknown workstream type \"{kind}\""));
        }
        let stored: KindPermissions = serde_json::from_value(stored.clone()).map_err(|_| format!("workstreamPermissions.{kind} has an invalid value"))?;
        if let Some(unknown) = stored.areas.iter().flatten().map(|(area, _)| area).find(|area| PermissionArea::from_wire(area).is_none()) {
            return Err(format!("Unknown permission area \"{unknown}\""));
        }
        parsed.insert(kind.clone(), stored);
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(value: Value) -> WorkstreamPermissions {
        parse_workstream_permissions(&value).unwrap()
    }

    #[test]
    fn nothing_stored_allows_everything() {
        for &kind in WorkstreamKind::ALL {
            for &area in PermissionArea::ALL {
                for &access in PermissionAccess::ALL {
                    assert!(decide(None, kind, area, access).allowed);
                    assert!(decide(Some(&WorkstreamPermissions::new()), kind, area, access).allowed);
                }
            }
        }
    }

    #[test]
    fn a_deny_list_blocks_only_what_it_names() {
        let stored = settings(json!({ "review": { "areas": { "repositories": { "write": false } } } }));
        let denied = decide(Some(&stored), WorkstreamKind::Review, PermissionArea::Repositories, PermissionAccess::Write);
        assert_eq!(denied, Decision { allowed: false, source: PermissionSource::Area });
        assert!(decide(Some(&stored), WorkstreamKind::Review, PermissionArea::Repositories, PermissionAccess::Read).allowed);
        assert!(decide(Some(&stored), WorkstreamKind::Work, PermissionArea::Repositories, PermissionAccess::Write).allowed);
    }

    #[test]
    fn an_allow_list_permits_only_what_it_names() {
        let stored = settings(json!({ "discovery": { "default": "deny", "areas": { "memory": { "read": true } } } }));
        assert!(decide(Some(&stored), WorkstreamKind::Discovery, PermissionArea::Memory, PermissionAccess::Read).allowed);
        let memory_write = decide(Some(&stored), WorkstreamKind::Discovery, PermissionArea::Memory, PermissionAccess::Write);
        assert_eq!(memory_write, Decision { allowed: false, source: PermissionSource::Default });
        assert!(!decide(Some(&stored), WorkstreamKind::Discovery, PermissionArea::Tools, PermissionAccess::Read).allowed);
    }

    #[test]
    fn the_refusal_names_the_permission() {
        let message = refusal(WorkstreamKind::Review, PermissionArea::Memory, PermissionAccess::Write);
        assert!(message.contains("memory.write"), "{message}");
        assert!(message.contains("Review"), "{message}");
    }

    #[test]
    fn setting_back_to_the_default_leaves_no_entry() {
        let mut stored = WorkstreamPermissions::new();
        set_area(&mut stored, WorkstreamKind::Review, PermissionArea::Tools, PermissionAccess::Write, Some(false));
        assert_eq!(stored.len(), 1);
        set_area(&mut stored, WorkstreamKind::Review, PermissionArea::Tools, PermissionAccess::Write, None);
        assert!(stored.is_empty());
        set_default(&mut stored, WorkstreamKind::Debt, PermissionDefault::Deny);
        assert!(!decide(Some(&stored), WorkstreamKind::Debt, PermissionArea::Desktop, PermissionAccess::Read).allowed);
        set_default(&mut stored, WorkstreamKind::Debt, PermissionDefault::Allow);
        assert!(stored.is_empty());
    }

    #[test]
    fn routes_map_to_an_area_and_access() {
        let none = Value::Null;
        assert_eq!(route_requirement("/api/agent/tools/open-change", &none), Some((PermissionArea::Repositories, PermissionAccess::Write)));
        assert_eq!(route_requirement("/api/agent/tools/access/read", &none), Some((PermissionArea::Environments, PermissionAccess::Read)));
        assert_eq!(route_requirement("/api/agent/tools/access/write/x/status", &none), Some((PermissionArea::Environments, PermissionAccess::Write)));
        assert_eq!(route_requirement("/api/agent/tools/investigate/targets", &none), Some((PermissionArea::Investigation, PermissionAccess::Read)));
        assert_eq!(route_requirement("/api/agent/tools/investigate/run", &none), Some((PermissionArea::Investigation, PermissionAccess::Write)));
        assert_eq!(route_requirement("/api/agent/tools", &json!({ "tool": "publish_image" })), None);
        assert_eq!(route_requirement("/api/agent/tools", &none), Some((PermissionArea::Repositories, PermissionAccess::Write)));
        assert_eq!(route_requirement("/api/agent/tools/attach-image", &none), None);
        assert_eq!(route_requirement("/api/agent/tools/status", &none), None);
        assert_eq!(route_requirement("/api/settings", &none), None);
    }

    #[test]
    fn an_agents_own_tool_call_reads_or_writes_by_the_read_only_rules() {
        let call = |tool: &str, input: Value| json!({ "tool": tool, "input": input });
        assert_eq!(route_requirement("/api/agent/tools/approval", &call("Bash", json!({ "command": "git status" }))), Some((PermissionArea::Tools, PermissionAccess::Read)));
        assert_eq!(route_requirement("/api/agent/tools/approval", &call("Bash", json!({ "command": "cargo test -p a 2>&1 | tee /tmp/t.log" }))), Some((PermissionArea::Tools, PermissionAccess::Read)));
        assert_eq!(route_requirement("/api/agent/tools/approval", &call("Bash", json!({ "command": "git commit -am x" }))), Some((PermissionArea::Tools, PermissionAccess::Write)));
        assert_eq!(route_requirement("/api/agent/tools/approval", &call("Bash", json!({ "command": "rm -rf build" }))), Some((PermissionArea::Tools, PermissionAccess::Write)));
        assert_eq!(route_requirement("/api/agent/tools/approval", &call("Edit", json!({ "file_path": "a.rs" }))), Some((PermissionArea::Tools, PermissionAccess::Write)));
    }

    #[test]
    fn a_library_tool_reads_by_its_permission_scope() {
        assert_eq!(tool_access("issues:read"), PermissionAccess::Read);
        assert_eq!(tool_access("change_request:write"), PermissionAccess::Write);
    }

    #[test]
    fn a_saved_setting_names_known_types_and_areas() {
        assert!(parse_workstream_permissions(&json!({ "nope": {} })).unwrap_err().contains("Unknown workstream type"));
        assert!(parse_workstream_permissions(&json!({ "review": { "areas": { "nope": {} } } })).unwrap_err().contains("Unknown permission area"));
        assert!(parse_workstream_permissions(&json!({ "review": { "areas": { "memory": { "read": "yes" } } } })).is_err());
        assert!(parse_workstream_permissions(&json!([])).is_err());
    }
}
