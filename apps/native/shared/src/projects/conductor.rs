//! Import from Conductor (`ImportProjectsDialog.tsx`): the catalog from
//! `GET /api/import/conductor`, its default selection, search and grouping,
//! and the `project.importConductor` / `project.syncConductor` payloads and
//! result sentences.

use crate::de;
use crate::projects::plural;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Candidate {
    #[serde(deserialize_with = "de::string")]
    pub external_id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub organization: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub root_path: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub workspace_count: i64,
    #[serde(deserialize_with = "de::number")]
    pub open_workspace_count: i64,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_active_at: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub hidden: bool,
    #[serde(deserialize_with = "de::flag")]
    pub available: bool,
    #[serde(deserialize_with = "de::flag")]
    pub already_imported: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub reason: Option<String>,
}

impl Candidate {
    pub fn organization_label(&self) -> &str {
        self.organization.as_deref().unwrap_or("Local")
    }

    pub fn selectable(&self) -> bool {
        self.available && !self.already_imported
    }

    /// `candidateLabel`: `acme · 2 open · 5 workspaces · hidden in Conductor`.
    pub fn label(&self) -> String {
        let mut bits = vec![self.organization_label().to_owned()];
        if self.open_workspace_count > 0 {
            bits.push(format!("{} open", self.open_workspace_count));
        }
        bits.push(format!(
            "{} workspace{}",
            self.workspace_count,
            plural(self.workspace_count as usize)
        ));
        if self.hidden {
            bits.push("hidden in Conductor".to_owned());
        }
        bits.join(" · ")
    }

    fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty()
            || format!(
                "{} {} {}",
                self.name,
                self.organization_label(),
                self.root_path.as_deref().unwrap_or("")
            )
            .to_lowercase()
            .contains(&q)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Counts {
    #[serde(deserialize_with = "de::number")]
    pub projects: i64,
    #[serde(rename = "openProjects", deserialize_with = "de::number")]
    pub open_projects: i64,
    #[serde(rename = "alreadyImported", deserialize_with = "de::number")]
    pub already_imported: i64,
}

/// `ConductorImportStatus`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportStatus {
    #[serde(deserialize_with = "de::flag")]
    pub available: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub db_path: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::vec")]
    pub candidates: Vec<Candidate>,
    pub counts: Counts,
}

impl ImportStatus {
    /// The dialog opens with every new, available, visible repository ticked.
    pub fn default_selection(&self) -> BTreeSet<String> {
        self.ids(|c| c.selectable() && !c.hidden)
    }

    /// Select all.
    pub fn all_selectable(&self) -> BTreeSet<String> {
        self.ids(Candidate::selectable)
    }

    /// Active only: importable repositories with open workspaces.
    pub fn active_selectable(&self) -> BTreeSet<String> {
        self.ids(|c| c.selectable() && c.open_workspace_count > 0)
    }

    pub fn importable(&self) -> usize {
        self.candidates.iter().filter(|c| c.selectable()).count()
    }

    fn ids(&self, keep: impl Fn(&Candidate) -> bool) -> BTreeSet<String> {
        self.candidates
            .iter()
            .filter(|c| keep(c))
            .map(|c| c.external_id.clone())
            .collect()
    }

    /// The search's matches grouped by organisation, organisations sorted
    /// case-insensitively like `localeCompare`, each keeping the catalog's order.
    pub fn grouped(&self, query: &str) -> Vec<(String, Vec<&Candidate>)> {
        let mut groups: Vec<(String, Vec<&Candidate>)> = Vec::new();
        for candidate in self.candidates.iter().filter(|c| c.matches(query)) {
            let org = candidate.organization_label();
            match groups.iter_mut().find(|(name, _)| name == org) {
                Some((_, rows)) => rows.push(candidate),
                None => groups.push((org.to_owned(), vec![candidate])),
            }
        }
        groups.sort_by(|a, b| (a.0.to_lowercase(), &a.0).cmp(&(b.0.to_lowercase(), &b.0)));
        groups
    }
}

/// Flip one repository in or out of the selection.
pub fn toggle(selected: &mut BTreeSet<String>, id: &str) {
    if !selected.remove(id) {
        selected.insert(id.to_owned());
    }
}

/// `project.importConductor`, or the web's refusal for an empty selection.
pub fn import_payload(selected: &BTreeSet<String>) -> Result<Value, String> {
    if selected.is_empty() {
        return Err("Select at least one project to import.".to_owned());
    }
    Ok(json!({ "externalIds": selected.iter().collect::<Vec<_>>(), "includeHidden": false }))
}

/// The footer's primary label.
pub fn import_label(selected: usize) -> String {
    match selected {
        0 => "Import projects".to_owned(),
        n => format!("Import {n} project{}", plural(n)),
    }
}

/// The first imported project, which becomes the selected project tab.
pub fn first_imported(result: Option<&Value>) -> Option<String> {
    result?
        .pointer("/imported/0/projectId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// `project.syncConductor`'s result as the web's note.
pub fn resync_note(result: Option<&Value>) -> String {
    let count = |key: &str| {
        result
            .and_then(|r| r.get(key))
            .and_then(Value::as_f64)
            .unwrap_or(0.)
            .max(0.) as usize
    };
    let workspaces = count("workstreams") + count("repaired");
    let (history, messages) = (count("history"), count("messages"));
    format!(
        "Re-synced {workspaces} workspace{} — added {history} history {} and {messages} chat message{}.",
        plural(workspaces),
        if history == 1 { "entry" } else { "entries" },
        plural(messages)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> ImportStatus {
        serde_json::from_value(json!({
            "available": true, "dbPath": "/db", "detail": "ok",
            "counts": { "projects": 4, "openProjects": 2, "alreadyImported": 1 },
            "candidates": [
                { "externalId": "a", "name": "api", "organization": "acme", "workspaceCount": 3,
                  "openWorkspaceCount": 2, "available": true, "rootPath": "/src/api" },
                { "externalId": "b", "name": "web", "organization": "acme", "workspaceCount": 1,
                  "openWorkspaceCount": 0, "available": true, "hidden": true },
                { "externalId": "c", "name": "notes", "organization": null, "workspaceCount": 1,
                  "available": true, "alreadyImported": true },
                { "externalId": "d", "name": "gone", "organization": "beta", "available": false,
                  "openWorkspaceCount": 1, "reason": "Checkout missing" },
                "not a candidate"
            ]
        }))
        .expect("status")
    }

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn selections_skip_imported_unavailable_and_by_default_hidden() {
        let status = status();
        assert_eq!(status.candidates.len(), 4);
        assert_eq!(status.counts.already_imported, 1);
        assert_eq!(status.default_selection(), set(&["a"]));
        assert_eq!(status.all_selectable(), set(&["a", "b"]));
        assert_eq!(status.active_selectable(), set(&["a"]));
        assert_eq!(status.importable(), 2);
    }

    #[test]
    fn groups_sort_by_organisation_and_search_reads_the_root_path() {
        let status = status();
        let groups: Vec<(String, Vec<&str>)> = status
            .grouped("")
            .into_iter()
            .map(|(org, rows)| (org, rows.iter().map(|c| c.name.as_str()).collect()))
            .collect();
        assert_eq!(
            groups,
            vec![
                ("acme".to_owned(), vec!["api", "web"]),
                ("beta".to_owned(), vec!["gone"]),
                ("Local".to_owned(), vec!["notes"]),
            ]
        );
        assert_eq!(status.grouped("SRC/API")[0].1[0].name, "api");
        assert_eq!(status.grouped(" local ")[0].0, "Local");
        assert!(status.grouped("zzz").is_empty());
    }

    #[test]
    fn labels_read_like_the_web() {
        let status = status();
        assert_eq!(status.candidates[0].label(), "acme · 2 open · 3 workspaces");
        assert_eq!(
            status.candidates[1].label(),
            "acme · 1 workspace · hidden in Conductor"
        );
        assert_eq!(import_label(0), "Import projects");
        assert_eq!(import_label(1), "Import 1 project");
        assert_eq!(import_label(3), "Import 3 projects");
    }

    #[test]
    fn import_needs_a_selection() {
        let mut selected = BTreeSet::new();
        assert_eq!(
            import_payload(&selected).unwrap_err(),
            "Select at least one project to import."
        );
        toggle(&mut selected, "b");
        toggle(&mut selected, "a");
        assert_eq!(
            import_payload(&selected).unwrap(),
            json!({ "externalIds": ["a", "b"], "includeHidden": false })
        );
        toggle(&mut selected, "a");
        assert_eq!(selected, set(&["b"]));
    }

    #[test]
    fn results_name_the_first_project_and_the_resync_totals() {
        let result = json!({ "imported": [{ "projectId": "p9" }, { "projectId": "p10" }] });
        assert_eq!(first_imported(Some(&result)).as_deref(), Some("p9"));
        assert_eq!(first_imported(None), None);
        assert_eq!(
            resync_note(Some(
                &json!({ "workstreams": 1, "repaired": 0, "history": 1, "messages": 1 })
            )),
            "Re-synced 1 workspace — added 1 history entry and 1 chat message."
        );
        assert_eq!(
            resync_note(Some(
                &json!({ "workstreams": 2, "repaired": 1, "history": 0, "messages": 7 })
            )),
            "Re-synced 3 workspaces — added 0 history entries and 7 chat messages."
        );
    }
}
