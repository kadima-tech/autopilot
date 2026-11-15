//! Pure navigation rules for the shell: the views toggle, which sidebar
//! sections are open, and j/k movement through the open groups' rows.

use autopilot_shared::present::{GroupKey, SidebarGroup};
use autopilot_shared::surface::Screen;
use std::collections::BTreeMap;

/// The views toggle, in the former workbench's order and wording.
/// Settings is not a view: it opens the Preferences window (⌘,).
pub const VIEWS: [(&str, Screen); 4] = [
    ("Engineering", Screen::Engineering),
    ("Design", Screen::Design),
    ("Planning", Screen::Planning),
    ("Projects", Screen::Projects),
];

/// The sidebar sections beyond the status groups.
pub const RUNTIMES: &str = "runtimes";
pub const HARNESSES: &str = "harnesses";

/// Whether a section is open: the user's choice, else its default (the
/// status groups' own default; Runtimes starts open, Harnesses closed as on
/// the web).
pub fn is_open(key: &str, saved: &BTreeMap<String, bool>) -> bool {
    saved.get(key).copied().unwrap_or_else(|| match key {
        RUNTIMES => true,
        HARNESSES => false,
        _ => GroupKey::from_key(key).is_some_and(GroupKey::open_by_default),
    })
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
    fn views_match_the_web_toggle() {
        let labels: Vec<_> = VIEWS.iter().map(|(label, _)| *label).collect();
        assert_eq!(
            labels,
            ["Engineering", "Design", "Planning", "Projects"]
        );
    }

    #[test]
    fn sections_use_the_saved_choice_or_their_default() {
        let mut saved = BTreeMap::new();
        assert!(is_open("needs_action", &saved));
        assert!(!is_open("ready", &saved));
        assert!(is_open(RUNTIMES, &saved));
        assert!(!is_open(HARNESSES, &saved));
        saved.insert("ready".to_owned(), true);
        saved.insert(HARNESSES.to_owned(), true);
        assert!(is_open("ready", &saved));
        assert!(is_open(HARNESSES, &saved));
    }

    #[test]
    fn j_and_k_walk_the_open_groups_in_order() {
        let workstreams = vec![
            ws("run", "running", 0),
            ws("need", "needs_action", 2),
            ws("done", "done", 0),
        ];
        let groups = sidebar_groups(&workstreams, &[], None);
        let open = |key: GroupKey| key != GroupKey::Recent;
        let rows = navigable(&groups, open);
        let ids: Vec<_> = rows.iter().map(|r| r.workstream_id.as_str()).collect();
        assert_eq!(ids, ["need", "need", "run"]);
        assert_eq!(current_row(&rows, None, Some("run")), Some(2));
        assert_eq!(current_row(&rows, Some(1), Some("need")), Some(1));
        assert_eq!(current_row(&rows, Some(2), Some("need")), Some(0));
        assert_eq!(current_row(&rows, None, Some("done")), None);
        assert_eq!(current_row(&rows, Some(0), None), None);
    }
}
