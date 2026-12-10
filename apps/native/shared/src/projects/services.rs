//! The project's services panel (Repositories tab): the services its
//! committed compose file declares and their state on the computers that run
//! them. The read model and its rules are `autopilot_contracts::project_services`;
//! this is only the wording.

use crate::api::ApiClient;
use crate::present::Tone;
pub use autopilot_contracts::project_services::{ProjectServiceView, ProjectServicesView, ServiceState};
use autopilot_contracts::project_services::EXTENSION_KEY;

pub const TITLE: &str = "Services";

pub const INTRO: &str = "The supporting services this project's work needs, such as a database, read from the \
     docker-compose file committed in its repository. The file stays a plain compose file: Autopilot's settings are \
     its `x-autopilot` keys, which `docker compose` ignores. A shared service runs once per computer; each workstream \
     gets its own database and login in it, so workstreams running at once never see each other's data. A service \
     no run uses is stopped.";

pub const NO_FILE: &str = "No compose file on the default branch (compose.yaml or docker-compose.yml). Commit one \
     with the services the work needs, and mark each one Autopilot should run with `x-autopilot: true`.";

pub const LOAD_FAILED: &str = "Could not read the project's services.";

/// Read the project's services.
pub fn load(client: &ApiClient, project_id: &str) -> Result<ProjectServicesView, String> {
    client.get_json::<ProjectServicesView>(&format!("/api/projects/{project_id}/services")).map_err(|error| error.panel_message("the services"))
}

pub fn state_label(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Starting => "Starting",
        ServiceState::Running => "Running",
        ServiceState::Stopped => "Stopped",
        ServiceState::Failed => "Failed",
        ServiceState::Unused => "Not run",
    }
}

pub fn state_tone(state: ServiceState) -> Tone {
    match state {
        ServiceState::Starting => Tone::Amber,
        ServiceState::Running => Tone::Green,
        ServiceState::Stopped => Tone::Faint,
        ServiceState::Failed => Tone::Red,
        ServiceState::Unused => Tone::Faint,
    }
}

/// How the service is run: shared with an assignment per workstream, or a container per workstream.
pub fn sharing(service: &ProjectServiceView) -> Option<String> {
    if !service.managed {
        return None;
    }
    let used = match service.workstreams.len() {
        0 => "no workstream uses it yet".to_owned(),
        1 => "1 workstream has its own database in it".to_owned(),
        n => format!("{n} workstreams each have their own database in it"),
    };
    Some(if service.shared {
        format!("Shared: one container for every workstream; {used}")
    } else {
        match service.workstreams.len() {
            0 => "A container per workstream; none runs yet".to_owned(),
            1 => "A container per workstream: 1 workstream has one".to_owned(),
            n => format!("A container per workstream: {n} workstreams have one"),
        }
    })
}

/// The short facts beside the name: image, the variable a run gets, where it runs.
pub fn facts(service: &ProjectServiceView) -> Vec<String> {
    let mut facts = Vec::new();
    if let Some(image) = &service.image {
        facts.push(image.clone());
    }
    if let Some(env) = &service.env {
        facts.push(format!("runs get {env}"));
    }
    if !service.runtimes.is_empty() {
        facts.push(format!("on {}", service.runtimes.join(", ")));
    }
    facts
}

/// The line under the list: which file, and how many services Autopilot runs.
pub fn summary(view: &ProjectServicesView) -> Option<String> {
    let file = view.file.as_deref()?;
    let managed = view.services.iter().filter(|service| service.managed).count();
    Some(format!(
        "From {file}: {} of {} service{} run by Autopilot. Add `{EXTENSION_KEY}: true` to a service to run it.",
        managed,
        view.services.len(),
        if view.services.len() == 1 { "" } else { "s" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::project_services::declaration;

    #[test]
    fn a_shared_database_says_each_workstream_has_its_own() {
        let (mut view, _) = declaration("p", "docker-compose.yml", "services:\n  db:\n    image: postgres:17\n    x-autopilot: true\n  cache:\n    image: redis\n", None);
        view.services[0].state = ServiceState::Running;
        view.services[0].workstreams = vec!["ws_1".into(), "ws_2".into()];
        view.services[0].runtimes = vec!["Mac Studio".into()];
        let db = &view.services[0];
        assert_eq!(sharing(db).unwrap(), "Shared: one container for every workstream; 2 workstreams each have their own database in it");
        assert_eq!(facts(db), ["postgres:17", "runs get DATABASE_URL", "on Mac Studio"]);
        assert_eq!((state_label(db.state), state_tone(db.state)), ("Running", Tone::Green));
        assert_eq!(sharing(&view.services[1]), None);
        assert_eq!(state_label(view.services[1].state), "Not run");
        assert_eq!(summary(&view).unwrap(), "From docker-compose.yml: 1 of 2 services run by Autopilot. Add `x-autopilot: true` to a service to run it.");
    }
}
