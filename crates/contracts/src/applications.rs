//! A project's applications (`applications.ts`): the products a project
//! contains, project-wide and named by id wherever they appear.

use crate::contract;

pub const APPLICATION_NAME_MAX: usize = 60;
pub const APPLICATIONS_MAX: usize = 20;

#[contract]
pub struct ProjectApplication {
    #[contract(trim, min = 1, max = 64)]
    pub id: String,
    #[contract(trim, min = 1, max = APPLICATION_NAME_MAX)]
    pub name: String,
    /// The project repository the application's code lives in; absent means
    /// the project's only (or first) repository.
    #[contract(trim, min = 1, max = 64)]
    pub repo_id: Option<String>,
}

/// The applications stored in a project's configuration, dropping anything malformed.
pub fn project_applications(configuration: &serde_json::Value) -> Vec<ProjectApplication> {
    let Some(serde_json::Value::Array(raw)) = configuration.get("applications") else { return Vec::new() };
    let mut found: Vec<ProjectApplication> = Vec::new();
    for parsed in raw.iter().filter_map(crate::schema::parse_opt::<ProjectApplication>) {
        if !found.iter().any(|app| app.id == parsed.id) {
            found.push(parsed);
        }
    }
    found
}

/// An id for a new application named `name`, unused among `taken`.
pub fn new_application_id(name: &str, taken: &[ProjectApplication]) -> String {
    let mut base = String::new();
    for ch in name.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            base.push(ch);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let base = base.strip_prefix('-').unwrap_or(&base);
    let base = base.strip_suffix('-').unwrap_or(base);
    let base = if base.is_empty() { "app".to_string() } else { base.chars().take(32).collect() };
    let mut id = base.clone();
    let mut n = 2;
    while taken.iter().any(|app| app.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// The application with `id` in a project's configuration.
pub fn project_application(configuration: &serde_json::Value, id: Option<&str>) -> Option<ProjectApplication> {
    let id = id.filter(|id| !id.is_empty())?;
    project_applications(configuration).into_iter().find(|app| app.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn applications_are_read_leniently_and_named_uniquely() {
        let config = json!({ "applications": [
            { "id": "web", "name": " Web " },
            { "id": "web", "name": "Duplicate" },
            { "id": "", "name": "No id" },
            "junk",
        ] });
        let apps = project_applications(&config);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Web");
        assert_eq!(project_applications(&json!([])).len(), 0);
        assert_eq!(new_application_id("Web", &apps), "web-2");
        assert_eq!(new_application_id("  Admin  UI! ", &apps), "admin-ui");
        assert_eq!(new_application_id("日本", &apps), "app");
        assert_eq!(project_application(&config, Some("web")).map(|app| app.name), Some("Web".into()));
        assert!(project_application(&config, None).is_none());
    }
}
