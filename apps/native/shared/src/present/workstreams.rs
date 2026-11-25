//! The live workstream list: unarchived workstreams, most recently updated
//! first, kept current from the stream's `workstream` messages.

use crate::api::Workstream;

pub fn sort_recent(list: &mut [Workstream]) {
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
}

/// A snapshot's list, keeping any workstream `held` already has in a newer
/// version: the snapshot may have been read before a live update arrived.
pub fn merge_snapshot(held: &[Workstream], snapshot: Vec<Workstream>) -> Vec<Workstream> {
    let mut list: Vec<Workstream> = snapshot
        .into_iter()
        .map(
            |incoming| match held.iter().find(|ws| ws.id == incoming.id) {
                Some(newer) if is_older(&incoming, newer) => newer.clone(),
                _ => incoming,
            },
        )
        .collect();
    sort_recent(&mut list);
    list
}

/// Whether `incoming` is older than `held`: built from fewer events. A view
/// without a version (an older control plane) is never called older.
pub fn is_older(incoming: &Workstream, held: &Workstream) -> bool {
    incoming.version > 0 && incoming.version < held.version
}

/// Apply one workstream update to `list`. An update older than the one held
/// is ignored, so a late answer cannot undo a newer one. An archived
/// workstream leaves the list unless it is `keep` (the one on show, which
/// stays so it can be restored). Returns whether its review state (status or
/// change request) changed, or it is new to the list.
pub fn upsert(list: &mut Vec<Workstream>, workstream: Workstream, keep: Option<&str>) -> bool {
    if list
        .iter()
        .any(|held| held.id == workstream.id && is_older(&workstream, held))
    {
        return false;
    }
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

    fn versioned(id: &str, version: i64, status: &str) -> Workstream {
        Workstream {
            id: id.into(),
            version,
            status: status.into(),
            updated_at: format!("2026-01-0{version}"),
            ..Default::default()
        }
    }

    #[test]
    fn a_late_older_update_never_undoes_a_newer_one() {
        let mut list = vec![versioned("a", 5, "ready_for_review")];
        assert!(!upsert(&mut list, versioned("a", 3, "running"), None));
        assert_eq!(list[0].status, "ready_for_review");
        assert!(upsert(&mut list, versioned("a", 6, "done"), None));
        assert_eq!(list[0].status, "done");
        // An older control plane sends no version: it is applied as before.
        upsert(&mut list, versioned("a", 0, "running"), None);
        assert_eq!(list[0].status, "running");
    }

    #[test]
    fn a_snapshot_keeps_what_the_stream_already_made_newer() {
        let held = vec![versioned("a", 7, "done")];
        let merged = merge_snapshot(
            &held,
            vec![versioned("a", 4, "running"), versioned("b", 2, "queued")],
        );
        assert_eq!(
            merged.iter().find(|ws| ws.id == "a").unwrap().status,
            "done"
        );
        assert_eq!(
            merged.len(),
            2,
            "the snapshot decides which workstreams are listed"
        );
    }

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
