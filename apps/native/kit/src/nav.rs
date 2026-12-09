//! Pure navigation rules for the sidebar: which status groups are open, and
//! j/k movement through the open groups' rows.

use autopilot_shared::present::{GroupKey, SidebarGroup};
use std::collections::BTreeMap;

/// Whether a group is open: the user's choice, else the status group's own
/// default.
pub fn is_open(key: &str, saved: &BTreeMap<String, bool>) -> bool {
    saved
        .get(key)
        .copied()
        .unwrap_or_else(|| GroupKey::from_key(key).is_some_and(GroupKey::open_by_default))
}

/// One selectable sidebar row, in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowRef {
    pub group: GroupKey,
    pub index: usize,
    pub workstream_id: String,
}

/// Every row of the open groups, top to bottom: what j/k walks.
pub fn navigable(groups: &[SidebarGroup], open: impl Fn(GroupKey) -> bool) -> Vec<RowRef> {
    groups
        .iter()
        .filter(|group| open(group.key))
        .flat_map(|group| {
            group.rows.iter().enumerate().map(|(index, row)| RowRef {
                group: group.key,
                index,
                workstream_id: row.workstream.id.clone(),
            })
        })
        .collect()
}

/// The row j/k moves from: the remembered row while it still shows the
/// selected workstream, else that workstream's first row.
pub fn current_row(
    rows: &[RowRef],
    remembered: Option<usize>,
    selected: Option<&str>,
) -> Option<usize> {
    let selected = selected?;
    remembered
        .filter(|&ix| {
            rows.get(ix)
                .is_some_and(|row| row.workstream_id == selected)
        })
        .or_else(|| rows.iter().position(|row| row.workstream_id == selected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::api::{Attention, Workstream};
    use autopilot_shared::present::sidebar_groups;

    fn ws(id: &str, status: &str, attentions: usize) -> Workstream {
        Workstream {
            id: id.into(),
            status: status.into(),
            attentions: (0..attentions)
                .map(|ix| Attention {
                    id: format!("{id}-{ix}"),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn groups_use_the_saved_choice_or_their_default() {
        let mut saved = BTreeMap::new();
        assert!(is_open("needs_action", &saved));
        assert!(!is_open("ready", &saved));
        saved.insert("ready".to_owned(), true);
        saved.insert("backlog".to_owned(), false);
        assert!(is_open("ready", &saved));
        assert!(!is_open("backlog", &saved));
        // Only status groups have a default.
        assert!(!is_open("not_a_group", &saved));
    }

    #[test]
    fn j_and_k_walk_the_open_groups_in_order() {
        let workstreams = vec![
            ws("run", "running", 0),
            ws("need", "needs_action", 2),
            ws("done", "done", 0),
        ];
        let groups = sidebar_groups(&workstreams, &[], None);
        let open = |key: GroupKey| key != GroupKey::Archived;
        let rows = navigable(&groups, open);
        let ids: Vec<_> = rows.iter().map(|r| r.workstream_id.as_str()).collect();
        assert_eq!(ids, ["need", "need", "done", "run"]);
        assert_eq!(current_row(&rows, None, Some("run")), Some(3));
        assert_eq!(current_row(&rows, Some(1), Some("need")), Some(1));
        assert_eq!(current_row(&rows, Some(2), Some("need")), Some(0));
        assert_eq!(current_row(&rows, None, Some("done")), Some(2));
        assert_eq!(current_row(&rows, Some(0), None), None);
    }
}
