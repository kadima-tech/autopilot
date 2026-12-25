use std::time::Duration;

use autopilot_contracts::project_services::ComposeService;
use indexmap::IndexMap;
use tokio::sync::Mutex;

use super::docker::{ContainerSpec, Docker};
use super::engine::{unowned_container_name, volume_name};
use super::{Services, StoredContainer};
use crate::logfile;

const FINISH_LIMIT: Duration = Duration::from_secs(20);
const ATTEMPTS: usize = 3;

static COPYING: Mutex<()> = Mutex::const_new(());

enum Failed {
    /// The old container started, stopped or went on during the copy, so the copy may be torn.
    Changed,
    Because(String),
}

impl From<String> for Failed {
    fn from(error: String) -> Self {
        Failed::Because(error)
    }
}

/// Makes this worker's own container with a copy of the volumes of `from`, which other workers may still use.
pub async fn take_over(services: &Services, docker: &Docker, spec: &ContainerSpec, from: &str, own: StoredContainer) -> Result<(), String> {
    let _one = COPYING.lock().await;
    if services.stored_container(&spec.project_id, &spec.name).is_some() {
        return Ok(());
    }
    if !services.is_copying(&spec.project_id, &spec.name) {
        if let Some(there) = existing(docker, &spec.name, &spec.service).await?.first() {
            return Err(format!("{there} exists but this worker has no record of it, so it does not replace it with the data of {from}; MAINTENANCE.md says what to do"));
        }
        services.change_project(&spec.project_id, |project| project.copies.insert(spec.name.clone(), own));
    }
    let recorded = services.stored_container(&spec.project_id, from).map(|old| old.volumes).unwrap_or_default();
    let mut problem = "another worker kept starting and stopping it".to_owned();
    for _ in 0..ATTEMPTS {
        discard_copy(docker, spec).await;
        match copy(docker, spec, from, &recorded).await {
            Ok(copied) => {
                services.finish_copy(&spec.project_id, &spec.name);
                if !copied.is_empty() {
                    logfile::line(&format!(
                        "copied the data of {from} ({}) to this worker's own {}. The old container and its volumes stay, since another worker may use them; MAINTENANCE.md says how to delete them",
                        copied.join(", "),
                        spec.name
                    ));
                }
                return Ok(());
            }
            Err(Failed::Changed) => {}
            Err(Failed::Because(error)) => {
                problem = error;
                break;
            }
        }
    }
    discard_copy(docker, spec).await;
    Err(format!("could not copy the data of {from}, which is unchanged: {problem}"))
}

/// Only while `copies` lists it: nothing has run on it yet.
async fn discard_copy(docker: &Docker, spec: &ContainerSpec) {
    docker.remove(&copier(spec)).await;
    docker.remove(&spec.name).await;
    for name in named_volumes(&spec.name, &spec.service) {
        docker.remove_volume(&name).await;
    }
}

/// Of a container and its named volumes, those that Docker has.
async fn existing(docker: &Docker, container: &str, service: &ComposeService) -> Result<Vec<String>, String> {
    let mut there = Vec::new();
    if docker.has_container(container).await? {
        there.push(container.to_owned());
    }
    for name in named_volumes(container, service) {
        if docker.has_volume(&name).await? {
            there.push(name);
        }
    }
    Ok(there)
}

fn named_volumes<'a>(container: &'a str, service: &'a ComposeService) -> impl Iterator<Item = String> + 'a {
    service.volumes.iter().filter(|volume| volume.named).map(move |volume| volume_name(container, &volume.source))
}

fn copier(spec: &ContainerSpec) -> String {
    format!("{}-copy", spec.name)
}

async fn copy(docker: &Docker, spec: &ContainerSpec, from: &str, recorded: &[String]) -> Result<Vec<String>, Failed> {
    let mut old = IndexMap::new();
    for volume in spec.service.volumes.iter().filter(|volume| volume.named) {
        let name = volume_name(from, &volume.source);
        if docker.has_volume(&name).await? {
            old.insert(volume.target.trim_end_matches('/').to_owned(), name);
        }
    }
    let exists = docker.has_container(from).await?;
    let mut spec = spec.clone();
    if exists {
        old.extend(docker.volumes(from).await?);
        spec.service.image = Some(docker.image_of(from).await?);
    }
    let mut homeless = Vec::new();
    for volume in recorded.iter().filter(|volume| !old.values().any(|known| known == *volume)) {
        if docker.has_volume(volume).await? {
            homeless.push(volume.clone());
        }
    }
    let mut placed = Vec::new();
    if !old.is_empty() {
        docker.create(&spec).await?;
        let own = docker.volumes(&spec.name).await?;
        for (target, volume) in old {
            match own.get(&target) {
                Some(own) => placed.push((volume, own.clone())),
                None => homeless.push(volume),
            }
        }
    }
    if !homeless.is_empty() {
        logfile::line(&format!("did not copy {}: the compose file no longer has a volume in that place", homeless.join(", ")));
    }

    let mut before = None;
    let mut froze = false;
    if exists {
        froze = docker.activity(from).await?.starts_with("running");
        if froze {
            if let Err(error) = docker.freeze(from).await {
                thaw(docker, from).await;
                return Err(error.into());
            }
        }
        before = Some(docker.activity(from).await);
    }
    let mut copied = Ok(Vec::new());
    for (volume, own) in placed {
        if let Err(error) = docker.copy_volume(&copier(&spec), &volume, &own).await {
            copied = Err(Failed::Because(error));
            break;
        }
        if let Ok(copied) = &mut copied {
            copied.push(volume);
        }
    }
    let unchanged = match before {
        Some(before) => before.is_ok() && before == docker.activity(from).await,
        None => true,
    };
    if froze {
        thaw(docker, from).await;
    }
    if unchanged { copied } else { Err(Failed::Changed) }
}

async fn thaw(docker: &Docker, name: &str) {
    if docker.activity(name).await.is_ok_and(|state| !state.starts_with("paused")) {
        return;
    }
    if let Err(error) = docker.thaw(name).await {
        logfile::line(&format!("could not unpause {name} after its data was copied ({error}); if it is still paused, `docker unpause {name}` lets it go on"));
    }
}

/// A worker that was killed during a copy left the old container paused.
pub async fn thaw_left_frozen(services: &Services, docker: &Docker) {
    let Ok(_one) = tokio::time::timeout(FINISH_LIMIT, COPYING.lock()).await else { return };
    for from in services.unfinished_copies() {
        if docker.has_container(&from).await != Ok(false) {
            thaw(docker, &from).await;
        }
    }
}

pub async fn name_unowned(docker: &Docker, project_id: &str, service: &ComposeService, workstream: Option<&str>, own: &str) {
    let old = unowned_container_name(project_id, &service.name, workstream);
    let left = existing(docker, &old, service).await.unwrap_or_default();
    if !left.is_empty() {
        logfile::line(&format!("left {} alone: this worker has no record of using it, so {own} starts empty; MAINTENANCE.md says how to copy or delete it", left.join(", ")));
    }
}
