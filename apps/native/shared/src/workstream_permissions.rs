//! How a workstream type's permissions read and edit in the application and workflows views.

pub use autopilot_contracts::views::WorkstreamKind;
pub use autopilot_contracts::workstream_permissions::{
    decide, PermissionAccess, PermissionArea, PermissionDefault, PermissionSource, WorkstreamPermissions,
};

use autopilot_contracts::workstream_permissions::{set_area, set_default};

pub const EDIT_HINT: &str =
    "What each workstream type may read and write. Nothing is restricted until you change a setting. A type that only reads stays read-only whatever is allowed here.";
pub const SAVED: &str = "Saved. Running workstreams are held to it on their next action.";

/// The workstream type a node's capability gives its workstreams; the engineering node's are plain work.
pub fn kind_of_capability(capability: &str) -> Option<WorkstreamKind> {
    WorkstreamKind::from_capability(capability).or((capability == "engineering").then_some(WorkstreamKind::Work))
}

pub fn kinds() -> &'static [WorkstreamKind] {
    WorkstreamKind::ALL
}

pub fn areas() -> &'static [PermissionArea] {
    PermissionArea::ALL
}

pub fn effective(settings: &WorkstreamPermissions, kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess) -> bool {
    decide(Some(settings), kind, area, access).allowed
}

pub fn default_of(settings: &WorkstreamPermissions, kind: WorkstreamKind) -> PermissionDefault {
    settings.get(kind.as_str()).and_then(|stored| stored.default).unwrap_or(PermissionDefault::Allow)
}

/// Flips one permission; one that lands on the type's default is stored as no setting.
pub fn toggled(settings: &WorkstreamPermissions, kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess) -> WorkstreamPermissions {
    let mut next = settings.clone();
    let allowed = !effective(settings, kind, area, access);
    let keeps_default = allowed == default_of(settings, kind).allowed();
    set_area(&mut next, kind, area, access, (!keeps_default).then_some(allowed));
    next
}

/// Switches a type between deny-list and allow-list; its per-area settings are cleared.
pub fn default_toggled(settings: &WorkstreamPermissions, kind: WorkstreamKind) -> WorkstreamPermissions {
    let mut next = settings.clone();
    set_default(&mut next, kind, default_of(settings, kind).toggled());
    next
}

pub fn source_note(settings: &WorkstreamPermissions, kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess) -> &'static str {
    match decide(Some(settings), kind, area, access).source {
        PermissionSource::Area => "set for this type",
        PermissionSource::Default => "the type's default",
        PermissionSource::Unchanged => "unchanged default",
    }
}

fn names(settings: &WorkstreamPermissions, kind: WorkstreamKind, allowed: bool) -> Vec<String> {
    areas()
        .iter()
        .flat_map(|&area| {
            PermissionAccess::ALL
                .iter()
                .filter(move |&&access| effective(settings, kind, area, access) == allowed)
                .map(move |&access| format!("{} {}", area.label().to_lowercase(), access.as_str()))
        })
        .collect()
}

/// One line for a type: everything allowed, or what is the exception to its default.
pub fn summary(settings: &WorkstreamPermissions, kind: WorkstreamKind) -> String {
    let denied = names(settings, kind, false);
    let allowed = names(settings, kind, true);
    match (denied.is_empty(), allowed.is_empty()) {
        (true, _) => "Everything allowed".to_owned(),
        (_, true) => "Everything denied".to_owned(),
        _ if default_of(settings, kind).allowed() => format!("Allowed except {}", denied.join(", ")),
        _ => format!("Denied except {}", allowed.join(", ")),
    }
}

pub fn read_only_note(kind: WorkstreamKind) -> Option<&'static str> {
    kind.read_only().then_some("Never commits or opens a pull request of its own, whatever is allowed here.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_changed_reads_as_everything_allowed() {
        let settings = WorkstreamPermissions::new();
        for &kind in kinds() {
            assert_eq!(summary(&settings, kind), "Everything allowed");
        }
    }

    #[test]
    fn toggling_denies_then_restores() {
        let denied = toggled(&WorkstreamPermissions::new(), WorkstreamKind::Review, PermissionArea::Repositories, PermissionAccess::Write);
        assert!(!effective(&denied, WorkstreamKind::Review, PermissionArea::Repositories, PermissionAccess::Write));
        assert!(effective(&denied, WorkstreamKind::Review, PermissionArea::Repositories, PermissionAccess::Read));
        assert_eq!(summary(&denied, WorkstreamKind::Review), "Allowed except repositories write");
        assert!(effective(&denied, WorkstreamKind::Work, PermissionArea::Repositories, PermissionAccess::Write));
        let restored = toggled(&denied, WorkstreamKind::Review, PermissionArea::Repositories, PermissionAccess::Write);
        assert!(restored.is_empty());
    }

    #[test]
    fn an_allow_list_names_what_it_permits() {
        let list = default_toggled(&WorkstreamPermissions::new(), WorkstreamKind::Discovery);
        assert_eq!(summary(&list, WorkstreamKind::Discovery), "Everything denied");
        let list = toggled(&list, WorkstreamKind::Discovery, PermissionArea::Memory, PermissionAccess::Read);
        assert_eq!(summary(&list, WorkstreamKind::Discovery), "Denied except memory read");
        assert_eq!(source_note(&list, WorkstreamKind::Discovery, PermissionArea::Memory, PermissionAccess::Read), "set for this type");
        assert_eq!(source_note(&list, WorkstreamKind::Discovery, PermissionArea::Tools, PermissionAccess::Read), "the type's default");
        let back = default_toggled(&list, WorkstreamKind::Discovery);
        assert!(back.is_empty());
    }

    #[test]
    fn a_node_capability_names_its_workstream_type() {
        assert_eq!(kind_of_capability("review"), Some(WorkstreamKind::Review));
        assert_eq!(kind_of_capability("engineering"), Some(WorkstreamKind::Work));
        assert_eq!(kind_of_capability("planning"), None);
    }

    #[test]
    fn only_a_reading_type_carries_the_read_only_note() {
        assert!(read_only_note(WorkstreamKind::Work).is_none());
        assert!(read_only_note(WorkstreamKind::Review).is_some());
    }
}
