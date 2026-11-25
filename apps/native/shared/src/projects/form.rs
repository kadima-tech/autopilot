//! The project dialog's validation and payloads (`ProjectDialog.tsx`), and
//! the tab order write (`store.reorderProject`).

use super::checkout::is_local_path;
use super::{plural, Stage};
use crate::api::{Project, Repository};
use serde_json::{json, Map, Value};

/// Where a repository is checked out on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCheckout {
    pub path: String,
    pub machine_id: String,
}

/// A repository as the dialog sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoDraft {
    pub name: String,
    /// The remote's URL: typed, or read from the checkout. Never a folder.
    pub remote_url: String,
    pub default_branch: String,
    /// The folder the repository was added from, when it was a folder.
    pub local_checkout: Option<LocalCheckout>,
}

impl Default for RepoDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            remote_url: String::new(),
            default_branch: "main".to_owned(),
            local_checkout: None,
        }
    }
}

/// The control plane cannot open a folder on this computer, so a path is
/// never sent as the remote.
pub const FOLDER_AS_REMOTE: &str = "That is a folder on this computer, not a remote. Choose it with the folder field so its remote can be read, or enter the repository's remote URL.";

impl RepoDraft {
    /// `repoPayload`: blank fields are left out so the server derives them.
    fn payload(&self) -> Result<Map<String, Value>, String> {
        if is_local_path(&self.remote_url) {
            return Err(FOLDER_AS_REMOTE.to_owned());
        }
        let mut out = Map::new();
        for (key, value) in [
            ("name", &self.name),
            ("remoteUrl", &self.remote_url),
            ("defaultBranch", &self.default_branch),
        ] {
            let value = value.trim();
            if !value.is_empty() {
                out.insert(key.to_owned(), json!(value));
            }
        }
        if let Some(checkout) = &self.local_checkout {
            out.insert(
                "localCheckout".to_owned(),
                json!({ "path": checkout.path, "machineId": checkout.machine_id }),
            );
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectForm {
    pub name: String,
    pub description: String,
    pub stage: Stage,
    /// Only used when creating.
    pub first_repo: RepoDraft,
}

impl Default for ProjectForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            stage: Stage::Planning,
            first_repo: RepoDraft::default(),
        }
    }
}

pub const NAME_REQUIRED: &str = "A project name is required.";

impl ProjectForm {
    /// The form for an existing project.
    pub fn editing(project: &Project) -> Self {
        Self {
            name: project.name.clone(),
            description: project.description.clone().unwrap_or_default(),
            stage: Stage::of(project),
            first_repo: RepoDraft::default(),
        }
    }

    /// `project.create`, or the web's sentence for what is missing.
    pub fn create_payload(&self) -> Result<Value, String> {
        if self.name.trim().is_empty() {
            return Err(NAME_REQUIRED.to_owned());
        }
        let repo = &self.first_repo;
        if !repo.name.trim().is_empty() && repo.remote_url.trim().is_empty() {
            return Err("Enter a remote URL (or choose a local checkout) for the first repository, or leave its name blank.".to_owned());
        }
        let repositories: Vec<Value> = if repo.remote_url.trim().is_empty() {
            Vec::new()
        } else {
            vec![Value::Object(repo.payload()?)]
        };
        Ok(json!({
            "name": self.name.trim(),
            "description": self.description.trim(),
            "stage": self.stage.key(),
            "repositories": repositories,
        }))
    }

    /// `project.update` for name, description and stage.
    pub fn update_payload(&self, project_id: &str) -> Result<Value, String> {
        if self.name.trim().is_empty() {
            return Err(NAME_REQUIRED.to_owned());
        }
        Ok(json!({
            "projectId": project_id,
            "name": self.name.trim(),
            "description": self.description.trim(),
            "stage": self.stage.key(),
        }))
    }
}

pub fn add_repository_payload(project_id: &str, repo: &RepoDraft) -> Result<Value, String> {
    if repo.remote_url.trim().is_empty() {
        return Err("Enter a remote URL or choose a local checkout for the repository.".to_owned());
    }
    let mut payload = repo.payload()?;
    payload.insert("projectId".into(), json!(project_id));
    Ok(Value::Object(payload))
}

pub fn remove_repository_payload(project_id: &str, repo_id: &str) -> Value {
    json!({ "projectId": project_id, "repoId": repo_id })
}

pub fn assign_repository_payload(project_id: &str, repo_id: &str) -> Value {
    json!({ "projectId": project_id, "repoId": repo_id })
}

/// A repository with workstreams cannot be removed (the server keeps it).
pub fn removable(repo: &Repository) -> bool {
    repo.workstream_count == 0
}

/// Repositories of other projects that can be assigned to `project_id`.
pub fn assignable<'a>(
    projects: &'a [Project],
    project_id: &str,
) -> Vec<(&'a Repository, &'a Project)> {
    projects
        .iter()
        .filter(|project| project.id != project_id)
        .flat_map(|project| project.repositories.iter().map(move |repo| (repo, project)))
        .collect()
}

/// `checkout — Checkout · 2 workstreams`.
pub fn assignable_label(repo: &Repository, project: &Project) -> String {
    let count = repo.workstream_count.max(0) as usize;
    format!(
        "{} — {} · {count} workstream{}",
        repo.name,
        project.name,
        plural(count)
    )
}

/// The note after an assignment, from the command's result.
pub fn assign_note(repo_name: &str, source_project: &str, result: Option<&Value>) -> String {
    let number = |key: &str| {
        result
            .and_then(|r| r.get(key))
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as usize
    };
    let moved = number("movedWorkstreams");
    let cleared = number("clearedPlanningLinks");
    let removed = result
        .and_then(|r| r.get("sourceProjectRemoved"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts = vec![format!("Assigned {repo_name}")];
    if moved > 0 {
        parts.push(format!("{moved} workstream{} moved", plural(moved)));
    }
    if cleared > 0 {
        parts.push(format!(
            "{cleared} planning link{} cleared",
            plural(cleared)
        ));
    }
    if removed {
        parts.push(format!(
            "{source_project} was removed because it is now empty"
        ));
    }
    format!("{}.", parts.join(" · "))
}

/// The full order after moving `source` next to `target` (before it, or
/// after it when `after`). Hidden projects keep their relative order.
pub fn reorder(
    ids: &[String],
    source: &str,
    target: Option<&str>,
    after: bool,
) -> Option<Vec<String>> {
    if !ids.iter().any(|id| id == source) || target == Some(source) {
        return None;
    }
    let mut next: Vec<String> = ids.iter().filter(|id| *id != source).cloned().collect();
    match target.and_then(|t| next.iter().position(|id| id == t)) {
        Some(ix) => next.insert(if after { ix + 1 } else { ix }, source.to_owned()),
        None => next.push(source.to_owned()),
    }
    Some(next)
}

/// Move a project one place left (`-1`) or right (`1`) in the visible
/// order, as the web's Alt+←/→ does.
pub fn step(all: &[String], visible: &[String], id: &str, direction: isize) -> Option<Vec<String>> {
    let index = visible.iter().position(|v| v == id)?;
    let target = visible.get(index.checked_add_signed(direction)?)?;
    reorder(all, id, Some(target), direction > 0)
}

/// `ProjectTabs.dropOn`: `source` takes `target`'s place, landing after it
/// when it was dragged forward.
pub fn drop_on(ids: &[String], source: &str, target: &str) -> Option<Vec<String>> {
    let from = ids.iter().position(|id| id == source)?;
    let to = ids.iter().position(|id| id == target)?;
    reorder(ids, source, Some(target), from < to)
}

pub fn reorder_payload(ids: &[String]) -> Value {
    json!({ "projectIds": ids })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_requires_a_name_and_a_remote_for_a_named_repository() {
        let mut form = ProjectForm::default();
        assert_eq!(form.create_payload(), Err(NAME_REQUIRED.to_owned()));
        form.name = "  Checkout ".into();
        form.description = " Pay ".into();
        assert_eq!(
            form.create_payload().unwrap(),
            json!({ "name": "Checkout", "description": "Pay", "stage": "planning", "repositories": [] })
        );
        form.first_repo.name = "web".into();
        assert!(form
            .create_payload()
            .unwrap_err()
            .starts_with("Enter a remote URL"));
        form.first_repo.remote_url = " git@github.com:acme/web.git ".into();
        form.stage = Stage::Active;
        assert_eq!(
            form.create_payload().unwrap()["repositories"],
            json!([{ "name": "web", "remoteUrl": "git@github.com:acme/web.git", "defaultBranch": "main" }])
        );
        form.first_repo.name.clear();
        form.first_repo.default_branch = " ".into();
        assert_eq!(
            form.create_payload().unwrap()["repositories"],
            json!([{ "remoteUrl": "git@github.com:acme/web.git" }])
        );
        assert_eq!(form.create_payload().unwrap()["stage"], json!("active"));
    }

    #[test]
    fn a_folder_is_never_sent_as_the_remote() {
        let mut form = ProjectForm {
            name: "Home Network".into(),
            ..Default::default()
        };
        for folder in [
            "/Volumes/Development/home-network",
            "~/code/app",
            "file:///Users/me/app",
            "./app",
        ] {
            form.first_repo.remote_url = folder.into();
            assert_eq!(
                form.create_payload(),
                Err(FOLDER_AS_REMOTE.to_owned()),
                "{folder}"
            );
            assert_eq!(
                add_repository_payload("p", &form.first_repo),
                Err(FOLDER_AS_REMOTE.to_owned()),
                "{folder}"
            );
        }
        // What the dialog sends for a folder: the remote git reported, and where the folder is.
        form.first_repo = RepoDraft {
            name: "home-network".into(),
            remote_url: "git@github.com:kadima-tech/home-network.git".into(),
            default_branch: "main".into(),
            local_checkout: Some(LocalCheckout {
                path: "/Volumes/Development/home-network".into(),
                machine_id: "mach_1".into(),
            }),
        };
        let expected = json!({
            "name": "home-network",
            "remoteUrl": "git@github.com:kadima-tech/home-network.git",
            "defaultBranch": "main",
            "localCheckout": { "path": "/Volumes/Development/home-network", "machineId": "mach_1" },
        });
        assert_eq!(
            form.create_payload().unwrap()["repositories"],
            json!([expected])
        );
        let mut added = expected;
        added["projectId"] = json!("p");
        assert_eq!(
            add_repository_payload("p", &form.first_repo).unwrap(),
            added
        );
    }

    #[test]
    fn update_sends_name_description_and_stage() {
        let project = Project {
            id: "p1".into(),
            name: "Old".into(),
            stage: "paused".into(),
            ..Default::default()
        };
        let mut form = ProjectForm::editing(&project);
        assert_eq!(form.stage, Stage::Paused);
        form.name = "New ".into();
        assert_eq!(
            form.update_payload("p1").unwrap(),
            json!({ "projectId": "p1", "name": "New", "description": "", "stage": "paused" })
        );
        form.name = " ".into();
        assert!(form.update_payload("p1").is_err());
    }

    #[test]
    fn repository_writes_build_the_web_payloads() {
        let mut draft = RepoDraft::default();
        assert!(add_repository_payload("p", &draft).is_err());
        draft.remote_url = "git@github.com:acme/x.git".into();
        assert_eq!(
            add_repository_payload("p", &draft).unwrap(),
            json!({ "projectId": "p", "remoteUrl": "git@github.com:acme/x.git", "defaultBranch": "main" })
        );
        assert_eq!(
            remove_repository_payload("p", "r"),
            json!({ "projectId": "p", "repoId": "r" })
        );
        let busy = Repository {
            workstream_count: 1,
            ..Default::default()
        };
        assert!(!removable(&busy));
    }

    #[test]
    fn assignment_lists_other_projects_and_explains_the_result() {
        let repo = |id: &str| Repository {
            id: id.into(),
            name: id.into(),
            workstream_count: 2,
            ..Default::default()
        };
        let projects = vec![
            Project {
                id: "a".into(),
                name: "A".into(),
                repositories: vec![repo("a1")],
                ..Default::default()
            },
            Project {
                id: "b".into(),
                name: "B".into(),
                repositories: vec![repo("b1"), repo("b2")],
                ..Default::default()
            },
        ];
        let options = assignable(&projects, "a");
        assert_eq!(options.len(), 2);
        assert_eq!(
            assignable_label(options[0].0, options[0].1),
            "b1 — B · 2 workstreams"
        );
        let result = json!({ "movedWorkstreams": 2, "clearedPlanningLinks": 1, "sourceProjectRemoved": true });
        assert_eq!(
            assign_note("b1", "B", Some(&result)),
            "Assigned b1 · 2 workstreams moved · 1 planning link cleared · B was removed because it is now empty."
        );
        assert_eq!(assign_note("b1", "B", None), "Assigned b1.");
    }

    #[test]
    fn reorder_moves_one_id_and_keeps_the_rest() {
        let ids: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            reorder(&ids, "a", Some("c"), true).unwrap(),
            ["b", "c", "a", "d"]
        );
        assert_eq!(
            reorder(&ids, "d", Some("b"), false).unwrap(),
            ["a", "d", "b", "c"]
        );
        assert_eq!(
            reorder(&ids, "b", None, false).unwrap(),
            ["a", "c", "d", "b"]
        );
        assert_eq!(reorder(&ids, "x", Some("a"), false), None);
        assert_eq!(reorder(&ids, "a", Some("a"), false), None);

        let visible: Vec<String> = ["a", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(step(&ids, &visible, "c", -1).unwrap(), ["c", "a", "b", "d"]);
        assert_eq!(step(&ids, &visible, "c", 1).unwrap(), ["a", "b", "d", "c"]);
        assert_eq!(step(&ids, &visible, "a", -1), None);
        assert_eq!(step(&ids, &visible, "d", 1), None);
        assert_eq!(drop_on(&ids, "a", "c").unwrap(), ["b", "c", "a", "d"]);
        assert_eq!(drop_on(&ids, "d", "b").unwrap(), ["a", "d", "b", "c"]);
        assert_eq!(drop_on(&ids, "b", "b"), None);
        assert_eq!(drop_on(&ids, "b", "x"), None);
        assert_eq!(
            reorder_payload(&ids[..2]),
            json!({ "projectIds": ["a", "b"] })
        );
    }
}
