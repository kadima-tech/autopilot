use std::time::{Duration, Instant};

use autopilot_contracts::project_services::{DockerCheck, DOCKER_INSTALL_FIX, DOCKER_START_FIX};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

use super::docker::Docker;

pub const PROBE_IMAGE: &str = "busybox:1.37";
pub const NAME_PREFIX: &str = "autopilot-docker-check-";
const PROBE_PORT: u16 = 8080;
const LIVES_FOR: Duration = Duration::from_secs(5 * 60);
const ABANDONED_AFTER: Duration = Duration::from_secs(10 * 60);
const FINISH_LIMIT: Duration = Duration::from_secs(10);
const PASSED_FOR: Duration = Duration::from_secs(10 * 60);
const FAILED_FOR: Duration = Duration::from_secs(2 * 60);
const ANSWER_LIMIT: Duration = Duration::from_secs(15);

static PROBED: Mutex<Option<(Instant, Result<(), String>)>> = Mutex::const_new(None);

pub async fn check() -> DockerCheck {
    let Some(docker) = Docker::installed() else {
        return verdict(false, false, None, None, Some(format!("Docker is not installed on this computer. {DOCKER_INSTALL_FIX}")));
    };
    let version = match docker.server_version().await {
        Ok(version) => version,
        Err(error) => return verdict(true, false, None, None, Some(format!("Docker is installed but not running ({error}). {DOCKER_START_FIX}"))),
    };
    let version = (!version.is_empty()).then_some(version);
    match loopback(&docker).await {
        Ok(()) => verdict(true, true, Some(true), version, None),
        Err(problem) => verdict(true, true, Some(false), version, Some(problem)),
    }
}

pub fn signature(check: &DockerCheck) -> String {
    format!("{}{}{:?}{}", check.installed, check.running, check.loopback, check.problem.as_deref().unwrap_or_default())
}

fn verdict(installed: bool, running: bool, loopback: Option<bool>, version: Option<String>, problem: Option<String>) -> DockerCheck {
    DockerCheck { installed, running, loopback, version, problem, checked_at: autopilot_contracts::js::now_iso() }
}

async fn loopback(docker: &Docker) -> Result<(), String> {
    let mut probed = PROBED.lock().await;
    if let Some((at, result)) = probed.as_ref() {
        let keep = if result.is_ok() { PASSED_FOR } else { FAILED_FOR };
        if at.elapsed() < keep {
            return result.clone();
        }
    }
    let result = probe(docker, std::process::id()).await;
    *probed = Some((Instant::now(), result.clone()));
    result
}

/// Gives a check that is under way the time to remove its container.
pub async fn finished() {
    let _ = tokio::time::timeout(FINISH_LIMIT, PROBED.lock()).await;
}

async fn probe(docker: &Docker, process: u32) -> Result<(), String> {
    remove_abandoned(docker).await;
    let name = docker.own_name(NAME_PREFIX, &process.to_string());
    let result = probe_container(docker, &name).await;
    docker.remove(&name).await;
    result
}

/// Any worker's, once it is too old to be in use: a worker whose data directory is gone never comes back for its own.
async fn remove_abandoned(docker: &Docker) {
    for name in docker.all_named(NAME_PREFIX).await {
        let abandoned = docker.is_own_name(NAME_PREFIX, &name) || docker.older_than(&name, ABANDONED_AFTER).await;
        if abandoned && docker.remove(&name).await {
            crate::logfile::line(&format!("removed the Docker check container {name}, left by a check that was cut off"));
        }
    }
}

async fn probe_container(docker: &Docker, name: &str) -> Result<(), String> {
    docker.ensure_image(PROBE_IMAGE).await.map_err(|error| format!("{error}. The check needs that image; give this computer access to Docker Hub, then restart the worker"))?;
    let serve = format!("httpd -p {PROBE_PORT}; exec sleep {}", LIVES_FOR.as_secs());
    docker
        .run_throwaway(name, &format!("127.0.0.1::{PROBE_PORT}"), PROBE_IMAGE, &["sh", "-c", &serve])
        .await
        .map_err(|error| format!("Docker runs but could not start a container ({error}). {DOCKER_START_FIX}"))?;
    let Some((host, published)) = docker.published(name, PROBE_PORT).await else {
        return Err("Docker runs but did not publish a port on this computer's loopback. Restart Docker, then restart the worker".to_owned());
    };
    answers(&host, published).await.map_err(|error| unreachable_problem(&host, published, &error))
}

async fn answers(host: &str, port: u16) -> Result<(), String> {
    let started = Instant::now();
    let mut last = String::new();
    while started.elapsed() < ANSWER_LIMIT {
        match http_status_line(host, port).await {
            Ok(line) if line.starts_with("HTTP/") => return Ok(()),
            Ok(line) => last = format!("it answered `{line}`"),
            Err(error) => last = error,
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Err(last)
}

async fn http_status_line(host: &str, port: u16) -> Result<String, String> {
    let connect = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect((host, port)));
    let mut stream = connect.await.map_err(|_| "the connection timed out".to_owned())?.map_err(|error| error.to_string())?;
    stream.write_all(b"GET / HTTP/1.0\r\n\r\n").await.map_err(|error| error.to_string())?;
    let mut buffer = [0u8; 64];
    let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buffer)).await.map_err(|_| "no answer".to_owned())?.map_err(|error| error.to_string())?;
    if read == 0 {
        return Err("the connection closed without an answer".to_owned());
    }
    Ok(String::from_utf8_lossy(&buffer[..read]).lines().next().unwrap_or_default().to_owned())
}

fn unreachable_problem(host: &str, port: u16, error: &str) -> String {
    format!(
        "Docker runs, but the port it published at {host}:{port} did not answer this worker ({error}). Runs reach project services through such ports: \
         run the worker on the computer itself rather than inside a container or VM, and restart Docker if its port forwarding is stuck"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::engines::fake_engine::FakeEngine;

    #[tokio::test]
    async fn a_listening_http_server_answers_and_a_closed_port_does_not() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 64];
            let _ = socket.read(&mut request).await;
            socket.write_all(b"HTTP/1.0 404 Not Found\r\n\r\n").await.unwrap();
        });
        assert_eq!(http_status_line("127.0.0.1", port).await.unwrap(), "HTTP/1.0 404 Not Found");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        assert!(http_status_line("127.0.0.1", closed).await.is_err());
    }

    #[test]
    fn the_signature_ignores_when_the_check_ran() {
        let a = verdict(true, true, Some(true), Some("27.1".into()), None);
        let mut b = a.clone();
        b.checked_at = "2030-01-01T00:00:00Z".into();
        assert_eq!(signature(&a), signature(&b));
        assert_ne!(signature(&a), signature(&verdict(true, false, None, None, Some("not running".into()))));
        assert!(unreachable_problem("127.0.0.1", 55000, "refused").contains("127.0.0.1:55000"));
    }

    #[cfg(unix)]
    async fn killed_halfway(docker: Docker, process: u32, made: impl Fn() -> bool) {
        let check = tokio::spawn(async move { probe(&docker, process).await });
        tokio::time::timeout(Duration::from_secs(30), async {
            while !made() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the check made no container");
        check.abort();
        let _ = check.await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_check_killed_halfway_leaves_no_container_once_the_worker_checks_again() {
        let fake = FakeEngine::new();
        let docker = Docker::of_worker(fake.bin(), &fake.dir().join("worker"));
        fake.hang_after_create(true);
        killed_halfway(docker.clone(), 1, || !fake.containers().is_empty()).await;
        assert_eq!(fake.containers().len(), 1, "the kill came before the container started");
        fake.hang_after_create(false);
        let _ = probe(&docker, 2).await;
        assert_eq!(fake.containers(), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_check_removes_what_other_workers_abandoned_but_not_what_they_are_using() {
        let fake = FakeEngine::new();
        let other = Docker::of_worker(fake.bin(), &fake.dir().join("other")).own_name(NAME_PREFIX, "7");
        fake.put("autopilot-docker-check-1", "created", "autopilot.services\n");
        fake.made_at("autopilot-docker-check-1", "2026-12-23T16:53:54.518617174Z");
        fake.put(&other, "running", "autopilot.services\n");
        fake.put("autopilot-svc-p-db", "exited", "autopilot.services\n");
        fake.made_at("autopilot-svc-p-db", "2026-12-20T14:21:41Z");
        fake.put("autopilot-docker-check-notes", "exited", "someone.else\n");
        fake.made_at("autopilot-docker-check-notes", "2026-12-20T14:21:41Z");

        let _ = probe(&Docker::of_worker(fake.bin(), &fake.dir().join("worker")), 2).await;
        let mut kept = [other, "autopilot-docker-check-notes".to_owned(), "autopilot-svc-p-db".to_owned()];
        kept.sort();
        assert_eq!(fake.containers(), kept);
    }

    #[tokio::test]
    async fn reports_this_computers_docker() {
        if std::env::var("AUTOPILOT_DOCKER_CHECK").is_err() {
            return;
        }
        let check = check().await;
        println!("{}", serde_json::to_string_pretty(&check).unwrap());
        assert_eq!(check.ready(), check.problem.is_none());
    }
}
