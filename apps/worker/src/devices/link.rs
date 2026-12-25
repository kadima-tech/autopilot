//! The way between a host and a device it made. The host reaches in; over it the device reaches the control plane and its
//! project's services, has what its runs bring opened, and says how many runs it has.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail};
use autopilot_reach::frames::{hear, say};
use autopilot_reach::mux::{Mux, Stream};
use autopilot_reach::wire::{pipe, End, Wire};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::opening::{open_here, Sealed};
use crate::services::{self, RunServices, ServicePort, Wanted};
use crate::state::Shared;

/// How long a device waits for its host to come back.
const HOST_WAIT: Duration = Duration::from_secs(30);
const AGAIN: Duration = Duration::from_secs(2);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Ask {
    /// The rest of the stream is a connection to the control plane.
    ControlPlane,
    Open(Sealed),
    /// How many runs work on the device now.
    Runs(usize),
    /// Runs the project's services for a run, for as long as the device keeps the stream open. `Starting` answers it.
    Services(Box<Wanted>),
    /// The rest of the stream is a connection to this service.
    Service(String),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Starting {
    Progress(String),
    Given(RunServices),
    Refused(String),
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Answer {
    problem: Option<String>,
    opened: String,
}

/// How a device names the control plane, and where the host finds it.
#[derive(Debug, PartialEq, Eq)]
pub struct Way {
    pub url: String,
    /// The name that must lead to the device itself; none when the address was a number or this computer.
    pub alias: Option<String>,
    host: String,
    port: u16,
}

/// The port a device listens on for a control plane that has no name of its own.
const OWN_PORT: u16 = 47_600;

/// A name stays as it is, because a certificate is for that name.
pub fn way(control_url: &str) -> anyhow::Result<Way> {
    let mut url = reqwest::Url::parse(control_url)?;
    let port = url.port_or_known_default().ok_or_else(|| anyhow!("{control_url} names no port"))?;
    let host = url.host_str().ok_or_else(|| anyhow!("{control_url} names no host"))?.trim_matches(['[', ']']).to_owned();
    if host != "localhost" && host.parse::<std::net::IpAddr>().is_err() {
        return Ok(Way { url: control_url.to_owned(), alias: Some(host.clone()), host, port });
    }
    url.set_host(Some("127.0.0.1"))?;
    url.set_port(Some(OWN_PORT)).map_err(|()| anyhow!("{control_url} takes no port"))?;
    Ok(Way { url: url.into(), alias: None, host, port })
}

/// The host's end: keeps one connection into the device for as long as this is awaited.
pub async fn hold(shared: Arc<Shared>, device_id: String, program: PathBuf, args: Vec<String>, runs: Arc<AtomicUsize>) {
    let device = Arc::new(Device { id: device_id, runs, services: Mutex::default() });
    loop {
        let mut command = Command::new(&program);
        command.args(&args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true);
        if let Ok(mut child) = command.spawn() {
            if let (Some(from), Some(to)) = (child.stdout.take(), child.stdin.take()) {
                serve(&shared, pipe(from, to, End::default()), &device).await;
            }
        }
        device.runs.store(0, Ordering::Relaxed);
        shared.stay_awake();
        tokio::time::sleep(AGAIN).await;
    }
}

/// A device as its host knows it.
struct Device {
    id: String,
    runs: Arc<AtomicUsize>,
    /// The services that run for it now, by what holds them.
    services: Mutex<HashMap<String, Vec<ServicePort>>>,
}

impl Device {
    fn service(&self, name: &str) -> Option<ServicePort> {
        self.services.lock().unwrap_or_else(|p| p.into_inner()).values().flatten().find(|at| at.service == name).cloned()
    }
}

async fn serve(shared: &Arc<Shared>, wire: Wire, device: &Arc<Device>) {
    let (_link, mut streams) = Mux::new(wire, false);
    let mut asked = JoinSet::new();
    while let Some(stream) = streams.recv().await {
        let (shared, device) = (shared.clone(), device.clone());
        asked.spawn(async move { answer(&shared, stream, &device).await });
        while asked.try_join_next().is_some() {}
    }
}

async fn join_to(mut stream: Stream, host: &str, port: u16) -> std::io::Result<()> {
    match TcpStream::connect((host, port)).await {
        Ok(mut there) => {
            say(&mut stream, &Answer::default()).await?;
            tokio::io::copy_bidirectional(&mut stream, &mut there).await.map(drop)
        }
        Err(err) => refuse(stream, err).await,
    }
}

async fn refuse(mut stream: Stream, problem: impl std::fmt::Display) -> std::io::Result<()> {
    say(&mut stream, &Answer { problem: Some(problem.to_string()), ..Answer::default() }).await
}

/// How long the control plane may take to say what a device is for.
const TOLD_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });

/// Whether the control plane says that the device does this work. A device could claim another workstream's.
async fn serves(shared: &Shared, device: &Device, wanted: &Wanted) -> bool {
    let said = || {
        let devices = shared.devices.wanted().unwrap_or_default();
        let serves = devices.into_iter().find(|made| made.device_id == device.id).and_then(|made| made.serves).unwrap_or_default();
        serves.iter().any(|work| work.workstream_id == wanted.workstream_id && work.project_id == wanted.project_id)
    };
    let told = async {
        while !said() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::time::timeout(TOLD_WITHIN, told).await.is_ok()
}

/// Runs services until the device lets go of them or is gone.
async fn run_services(shared: Arc<Shared>, device: Arc<Device>, mut stream: Stream, mut wanted: Wanted) -> std::io::Result<()> {
    static HOLDS: AtomicU64 = AtomicU64::new(0);
    if !serves(&shared, &device, &wanted).await {
        return say(&mut stream, &Starting::Refused("this device was not made for that work".into())).await;
    }
    wanted.run_id = format!("{}/{}/{}", device.id, wanted.run_id, HOLDS.fetch_add(1, Ordering::Relaxed));
    let (tell, mut told) = mpsc::unbounded_channel();
    let progress = move |line: &str| drop(tell.send(Starting::Progress(line.to_owned())));
    let starting = async {
        let given = services::acquire(&wanted, &shared.name, &progress).await;
        drop(progress);
        given
    };
    let telling = async {
        while let Some(line) = told.recv().await {
            let _ = say(&mut stream, &line).await;
        }
    };
    let (given, ()) = tokio::join!(starting, telling);
    device.services.lock().unwrap_or_else(|p| p.into_inner()).insert(wanted.run_id.clone(), given.ports.clone());
    if say(&mut stream, &Starting::Given(given)).await.is_ok() {
        let _ = stream.read(&mut [0]).await;
    }
    device.services.lock().unwrap_or_else(|p| p.into_inner()).remove(&wanted.run_id);
    services::release_run(&wanted.run_id).await;
    Ok(())
}

async fn answer(shared: &Arc<Shared>, mut stream: Stream, device: &Arc<Device>) -> std::io::Result<()> {
    match hear(&mut stream).await? {
        Ask::ControlPlane => match way(&shared.config.control_url) {
            Ok(way) => join_to(stream, &way.host, way.port).await,
            Err(err) => refuse(stream, err).await,
        },
        Ask::Open(sealed) => match open_here(shared, &sealed) {
            Ok(bytes) => say(&mut stream, &Answer { opened: STANDARD.encode(bytes), problem: None }).await,
            Err(err) => refuse(stream, format!("{err:#}")).await,
        },
        Ask::Runs(count) => {
            device.runs.store(count, Ordering::Relaxed);
            shared.stay_awake();
            say(&mut stream, &Answer::default()).await
        }
        Ask::Services(wanted) => {
            // Apart from the link, whose end must not cut a start or a release short.
            tokio::spawn(run_services(shared.clone(), device.clone(), stream, *wanted));
            Ok(())
        }
        Ask::Service(name) => match device.service(&name) {
            Some(at) => join_to(stream, &at.host, at.port).await,
            None => refuse(stream, format!("{name} does not run for this device")).await,
        },
    }
}

/// The device's end. Its host may go away and come back.
pub struct HostLink {
    link: watch::Sender<Option<Mux>>,
    runs: watch::Sender<usize>,
    /// What keeps the services of each run, and the ways to them, open.
    services: Mutex<HashMap<String, JoinSet<()>>>,
}

impl HostLink {
    async fn mux(&self) -> anyhow::Result<Mux> {
        let mut link = self.link.subscribe();
        let there = link.wait_for(|link| link.as_ref().is_some_and(|mux| !mux.end.is_over()));
        let mux = match tokio::time::timeout(HOST_WAIT, there).await {
            Ok(Ok(mux)) => mux.clone(),
            _ => None,
        };
        mux.ok_or_else(|| anyhow!("the computer that made this device does not answer"))
    }

    pub async fn open(&self, sealed: Sealed) -> anyhow::Result<Vec<u8>> {
        let (_, answer) = ask(&self.mux().await?, &Ask::Open(sealed)).await?;
        Ok(STANDARD.decode(answer.opened)?)
    }

    pub fn tell_runs(&self, count: usize) {
        self.runs.send_replace(count);
    }

    /// Has the host run a project's services, which then answer here at the same addresses.
    pub async fn services(self: &Arc<Self>, wanted: &Wanted, progress: &(dyn Fn(&str) + Send + Sync)) -> anyhow::Result<RunServices> {
        let (mut stream, given) = self.start_services(wanted, progress).await?;
        let mut open = JoinSet::new();
        for at in &given.ports {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, at.port)).await.map_err(|err| anyhow!("port {} for {} is not free in this device: {err}", at.port, at.service))?;
            open.spawn(carry_all(self.clone(), listener, Ask::Service(at.service.clone())));
        }
        let (host, again) = (self.clone(), wanted.clone());
        open.spawn(async move {
            loop {
                let _ = stream.read(&mut [0]).await;
                stream = loop {
                    tokio::time::sleep(AGAIN).await;
                    if let Ok((stream, _)) = host.start_services(&again, &|_| {}).await {
                        break stream;
                    }
                };
            }
        });
        self.services.lock().unwrap_or_else(|p| p.into_inner()).insert(wanted.run_id.clone(), open);
        Ok(given)
    }

    async fn start_services(&self, wanted: &Wanted, progress: &(dyn Fn(&str) + Send + Sync)) -> anyhow::Result<(Stream, RunServices)> {
        let mut stream = self.mux().await?.stream().await?;
        say(&mut stream, &Ask::Services(Box::new(wanted.clone()))).await?;
        loop {
            match hear(&mut stream).await? {
                Starting::Progress(line) => progress(&line),
                Starting::Given(given) => return Ok((stream, given)),
                Starting::Refused(problem) => bail!(problem),
            }
        }
    }

    pub fn release_services(&self, run_id: &str) {
        self.services.lock().unwrap_or_else(|p| p.into_inner()).remove(run_id);
    }

    async fn carry(&self, mut from: TcpStream, to: Ask) -> anyhow::Result<()> {
        let (mut stream, _) = ask(&self.mux().await?, &to).await?;
        tokio::io::copy_bidirectional(&mut from, &mut stream).await?;
        Ok(())
    }
}

/// Carries every connection to a port in the device over the link.
async fn carry_all(host: Arc<HostLink>, listener: TcpListener, to: Ask) {
    let mut open = JoinSet::new();
    while let Ok((connection, from)) = listener.accept().await {
        if !from.ip().is_loopback() {
            continue;
        }
        let (host, to) = (host.clone(), to.clone());
        open.spawn(async move { host.carry(connection, to).await });
        while open.try_join_next().is_some() {}
    }
}

async fn ask(mux: &Mux, words: &Ask) -> anyhow::Result<(Stream, Answer)> {
    let mut stream = mux.stream().await?;
    say(&mut stream, words).await?;
    let answer: Answer = hear(&mut stream).await?;
    match answer.problem {
        Some(problem) => bail!(problem),
        None => Ok((stream, answer)),
    }
}

#[cfg(unix)]
pub use inside::{listen, pipe_to_worker};

#[cfg(unix)]
mod inside {
    use std::path::Path;

    use tokio::net::{UnixListener, UnixStream};

    use super::*;

    fn socket(data_dir: &Path) -> PathBuf {
        data_dir.join("host.sock")
    }

    impl HostLink {
        pub fn new() -> Arc<Self> {
            Arc::new(HostLink { link: watch::channel(None).0, runs: watch::channel(0).0, services: Mutex::default() })
        }

        /// Uses this connection from its host instead of an earlier one.
        pub(super) fn join(self: &Arc<Self>, wire: Wire) {
            let (mux, _streams) = Mux::new(wire, true);
            self.link.send_replace(Some(mux.clone()));
            let this = self.clone();
            tokio::spawn(async move {
                let mut runs = this.runs.subscribe();
                loop {
                    let count = *runs.borrow_and_update();
                    let told = ask(&mux, &Ask::Runs(count)).await;
                    let changed = tokio::select! { changed = runs.changed() => changed.is_ok(), () = mux.end.wait() => false };
                    if told.is_err() || !changed {
                        return;
                    }
                }
            });
        }
    }

    /// On macOS a program that is not root gets a port below 1024 only on every address at once.
    async fn own_port(port: u16) -> std::io::Result<TcpListener> {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await,
            bound => bound,
        }
    }

    /// Waits inside a device for its host, and offers the control plane where `control_url` says it is.
    pub async fn listen(data_dir: &Path, control_url: &str) -> anyhow::Result<Arc<HostLink>> {
        let socket = socket(data_dir);
        let _ = std::fs::remove_file(&socket);
        let hosts = UnixListener::bind(&socket)?;
        let port = reqwest::Url::parse(control_url)?.port_or_known_default().unwrap_or(OWN_PORT);
        let control = own_port(port).await?;
        let host = HostLink::new();
        tokio::spawn(carry_all(host.clone(), control, Ask::ControlPlane));
        let joining = host.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = hosts.accept().await {
                let (from, to) = stream.into_split();
                joining.join(pipe(from, to, End::default()));
            }
        });
        Ok(host)
    }

    /// What the host starts in a device: joins the command's input and output to the worker there.
    pub async fn pipe_to_worker(data_dir: &Path) -> i32 {
        let socket = socket(data_dir);
        for _ in 0..50 {
            if let Ok(stream) = UnixStream::connect(&socket).await {
                let (mut from, mut to) = stream.into_split();
                let (mut input, mut output) = (tokio::io::stdin(), tokio::io::stdout());
                tokio::select! {
                    _ = tokio::io::copy(&mut input, &mut to) => {}
                    _ = tokio::io::copy(&mut from, &mut output) => {}
                }
                return 0;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        eprintln!("the worker in this device does not answer");
        1
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use autopilot_contracts::harness_credentials::{create_vault_key, encrypt_harness_credential, LeaseCredential};
    use autopilot_reach::wire::pair;
    use tokio::io::AsyncWriteExt as _;

    fn credential(vault_key: &str) -> Sealed {
        let ciphertext = encrypt_harness_credential(vault_key, "sk-secret", None).unwrap();
        Sealed::Credential(LeaseCredential { profile_id: "p".into(), kind: "api_key".into(), env_var: "ANTHROPIC_API_KEY".into(), ciphertext })
    }

    fn join(shared: &Arc<Shared>, device: &Arc<HostLink>) -> (End, Arc<AtomicUsize>) {
        let (host, inside) = pair(End::default());
        let (end, runs) = (host.end.clone(), Arc::new(AtomicUsize::new(0)));
        let (serving, known) = (shared.clone(), Arc::new(Device { id: "made_1".into(), runs: runs.clone(), services: Mutex::default() }));
        tokio::spawn(async move { serve(&serving, host, &known).await });
        device.join(inside);
        (end, runs)
    }

    #[tokio::test]
    async fn a_device_reaches_the_control_plane_and_has_secrets_opened_without_the_vault_key() {
        let control = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/api/worker", control.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = control.accept().await {
                let mut said = [0; 5];
                stream.read_exact(&mut said).await.unwrap();
                stream.write_all(&said).await.unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(crate::state::test_shared(dir.path().into(), &url));
        let vault_key = create_vault_key().unwrap();
        let device = HostLink::new();
        let (first, runs) = join(&shared, &device);
        assert!(device.open(credential(&vault_key)).await.unwrap_err().to_string().contains("no wrapped vault key"));
        shared.vault.lock().unwrap().key = Some(vault_key.clone());
        assert_eq!(device.open(credential(&vault_key)).await.unwrap(), b"sk-secret");

        first.over("the host's worker restarts");
        join(&shared, &device);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(carry_all(device.clone(), listener, Ask::ControlPlane));
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        client.write_all(b"hello").await.unwrap();
        let mut heard = [0; 5];
        client.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"hello");
        assert_eq!(runs.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn a_host_knows_how_many_runs_a_device_has() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(crate::state::test_shared(dir.path().into(), "ws://127.0.0.1:1/api/worker"));
        let device = HostLink::new();
        device.tell_runs(1);
        let (_end, runs) = join(&shared, &device);
        for count in [1, 0] {
            device.tell_runs(count);
            tokio::time::timeout(Duration::from_secs(10), async {
                while runs.load(Ordering::Relaxed) != count {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the host was not told");
        }
    }

    fn wanted(workstream: &str, checkout: &std::path::Path) -> Wanted {
        Wanted { project_id: "proj_link".into(), workstream_id: workstream.into(), run_id: "run_1".into(), declared: services::Declared::read(checkout).unwrap() }
    }

    fn made_for(shared: &Shared, workstream: &str) {
        let serves = serde_json::json!([{ "workstreamId": workstream, "projectId": "proj_link" }]);
        let device = serde_json::json!({ "deviceId": "made_1", "name": "", "driver": "docker", "image": "", "cpus": 1, "memoryMb": 1, "awake": true, "ticket": null, "serves": serves });
        shared.devices.want(serde_json::from_value(serde_json::json!({ "devices": [device] })).unwrap());
    }

    #[tokio::test]
    async fn a_device_gets_no_services_of_work_it_was_not_made_for() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("compose.yaml"), "services: {}").unwrap();
        let shared = Arc::new(crate::state::test_shared(dir.path().into(), "ws://127.0.0.1:1/api/worker"));
        made_for(&shared, "ws_own");
        let device = HostLink::new();
        join(&shared, &device);
        let refused = device.services(&wanted("ws_other", dir.path()), &|_| {}).await.unwrap_err();
        assert!(refused.to_string().contains("not made for that work"), "{refused}");
        assert!(ask(&device.mux().await.unwrap(), &Ask::Service("db".into())).await.is_err(), "nor a way to one that runs for others");
        device.services(&wanted("ws_own", dir.path()), &|_| {}).await.unwrap();
    }

    #[tokio::test]
    async fn docker_a_device_uses_a_database_on_its_host_until_it_lets_go() {
        if std::env::var("AUTOPILOT_DOCKER_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set AUTOPILOT_DOCKER_TESTS=1 to run against Docker");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("compose.yaml"), "services:\n  cache:\n    image: busybox:1.37\n    command: nc -lk -p 6000 -e cat\n    ports: ['6000:6000']\n    x-autopilot: { share: false }\n").unwrap();
        services::init(dir.path(), |_| {});
        let shared = Arc::new(crate::state::test_shared(dir.path().into(), "ws://127.0.0.1:1/api/worker"));
        made_for(&shared, "ws_link");
        let device = HostLink::new();
        let (first, _) = join(&shared, &device);
        let (held, mut given) = device.start_services(&wanted("ws_link", dir.path()), &|_| {}).await.unwrap();
        let at = given.ports.pop().unwrap_or_else(|| panic!("{:?}", given.note));
        assert_eq!(given.env, [("CACHE_HOST".to_owned(), at.host.clone()), ("CACHE_PORT".to_owned(), at.port.to_string())]);
        let echo = |device: Arc<HostLink>| async move {
            let (mut stream, _) = ask(&device.mux().await.unwrap(), &Ask::Service("cache".into())).await.unwrap();
            stream.write_all(b"ping").await.unwrap();
            let mut heard = [0; 4];
            stream.read_exact(&mut heard).await.unwrap();
            assert_eq!(&heard, b"ping");
        };
        echo(device.clone()).await;
        first.over("the host's worker restarts");
        drop(held);
        join(&shared, &device);
        let (held, _) = device.start_services(&wanted("ws_link", dir.path()), &|_| {}).await.unwrap();
        echo(device.clone()).await;
        let gone = || async { services::release_workstreams(&["ws_link".to_owned()]).await };
        assert!(gone().await.is_empty(), "the device still uses it");
        drop(held);
        tokio::time::timeout(Duration::from_secs(20), async {
            while gone().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the host still holds it");
        services::docker::Docker::installed().unwrap().cli_for_tests(&["network", "rm", &services::engine::network_name(&services::owner(), "proj_link")]).await;
    }

    #[test]
    fn a_control_plane_with_a_name_keeps_it_and_one_without_gets_the_devices_own_address() {
        let named = way("wss://autopilot.example.com/api/worker").unwrap();
        assert_eq!((named.url.as_str(), named.alias.as_deref(), named.port), ("wss://autopilot.example.com/api/worker", Some("autopilot.example.com"), 443));
        for (url, host) in [("ws://127.0.0.1:3001/api/worker", "127.0.0.1"), ("ws://localhost:3001/api/worker", "localhost"), ("ws://[::1]:3001/api/worker", "::1")] {
            let way = way(url).unwrap();
            assert_eq!(way, Way { url: "ws://127.0.0.1:47600/api/worker".into(), alias: None, host: host.into(), port: 3001 });
        }
        assert!(way("nonsense").is_err());
    }
}
