//! The live workstream list: unarchived workstreams, most recently updated
//! first, kept current from the stream's `workstream` messages.

use crate::api::Workstream;

pub fn sort_recent(list: &mut [Workstream]) {
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
}

/// Apply one workstream update to `list`. An archived workstream leaves the
/// list unless it is `keep` (the one on show, which stays so it can be
/// restored). Returns whether its review state (status or change request)
/// changed, or it is new to the list.
pub fn upsert(list: &mut Vec<Workstream>, workstream: Workstream, keep: Option<&str>) -> bool {
    if workstream.archived && keep != Some(workstream.id.as_str()) {
        list.retain(|ws| ws.id != workstream.id);
        return false;
    }
    let changed = match list.iter_mut().find(|ws| ws.id == workstream.id) {
        Some(existing) => {
            let changed =
                existing.status != workstream.status || existing.pr_url != workstream.pr_url;
            *existing = workstream;
            changed
        }
        None => {
            list.push(workstream);
            true
        }
    };
    sort_recent(list);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: &str, updated_at: &str, status: &str) -> Workstream {
        Workstream {
            id: id.into(),
            updated_at: updated_at.into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn ids(list: &[Workstream]) -> Vec<&str> {
        list.iter().map(|ws| ws.id.as_str()).collect()
    }

    #[test]
    fn an_update_replaces_in_place_and_keeps_the_newest_first() {
        let mut list = vec![
            ws("a", "2026-01-02", "running"),
            ws("b", "2026-01-01", "running"),
        ];
        assert!(!upsert(&mut list, ws("b", "2026-01-03", "running"), None));
        assert_eq!(ids(&list), ["b", "a"]);
        assert!(
            upsert(&mut list, ws("a", "2026-01-04", "done"), None),
            "status changed"
        );
        assert!(
            upsert(&mut list, ws("c", "2026-01-05", "queued"), None),
            "new"
        );
        assert_eq!(ids(&list), ["c", "a", "b"]);
    }

    #[test]
    fn an_archived_workstream_leaves_unless_it_is_on_show() {
        let mut list = vec![ws("a", "2026-01-02", "done"), ws("b", "2026-01-01", "done")];
        let archived = |id: &str| Workstream {
            archived: true,
            ..ws(id, "2026-01-06", "done")
        };
        upsert(&mut list, archived("a"), None);
        assert_eq!(ids(&list), ["b"]);
        upsert(&mut list, archived("b"), Some("b"));
        assert_eq!(ids(&list), ["b"]);
        assert!(list[0].archived);
    }
}
