//! The way between a host and a device it made. The host reaches in; over it the device reaches the control plane, has
//! what its runs bring opened, and says how many runs it has.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail};
use autopilot_reach::frames::{hear, say};
use autopilot_reach::mux::{Mux, Stream};
use autopilot_reach::wire::{pipe, End, Wire};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::watch;

use crate::opening::{open_here, Sealed};
use crate::state::Shared;

/// How long a device waits for its host to come back.
const HOST_WAIT: Duration = Duration::from_secs(30);
const AGAIN: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Ask {
    /// The rest of the stream is a connection to the control plane.
    ControlPlane,
    Open(Sealed),
    /// How many runs work on the device now.
    Runs(usize),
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
pub async fn hold(shared: Arc<Shared>, program: PathBuf, args: Vec<String>, runs: Arc<AtomicUsize>) {
    loop {
        let mut command = Command::new(&program);
        command.args(&args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true);
        if let Ok(mut child) = command.spawn() {
            if let (Some(from), Some(to)) = (child.stdout.take(), child.stdin.take()) {
                serve(&shared, pipe(from, to, End::default()), &runs).await;
            }
        }
        runs.store(0, Ordering::Relaxed);
        shared.stay_awake();
        tokio::time::sleep(AGAIN).await;
    }
}

async fn serve(shared: &Arc<Shared>, wire: Wire, runs: &Arc<AtomicUsize>) {
    let (_link, mut streams) = Mux::new(wire, false);
    let mut asked = tokio::task::JoinSet::new();
    while let Some(stream) = streams.recv().await {
        let (shared, runs) = (shared.clone(), runs.clone());
        asked.spawn(async move { answer(&shared, stream, &runs).await });
        while asked.try_join_next().is_some() {}
    }
}

async fn answer(shared: &Shared, mut stream: Stream, runs: &AtomicUsize) -> std::io::Result<()> {
    match hear(&mut stream).await? {
        Ask::ControlPlane => {
            let connected = match way(&shared.config.control_url) {
                Ok(way) => TcpStream::connect((way.host.as_str(), way.port)).await.map_err(|err| err.to_string()),
                Err(err) => Err(err.to_string()),
            };
            match connected {
                Ok(mut control) => {
                    say(&mut stream, &Answer::default()).await?;
                    tokio::io::copy_bidirectional(&mut stream, &mut control).await?;
                }
                Err(problem) => say(&mut stream, &Answer { problem: Some(problem), ..Answer::default() }).await?,
            }
        }
        Ask::Open(sealed) => {
            let answer = match open_here(shared, &sealed) {
                Ok(bytes) => Answer { opened: STANDARD.encode(bytes), problem: None },
                Err(err) => Answer { problem: Some(format!("{err:#}")), ..Answer::default() },
            };
            say(&mut stream, &answer).await?;
        }
        Ask::Runs(count) => {
            runs.store(count, Ordering::Relaxed);
            shared.stay_awake();
            say(&mut stream, &Answer::default()).await?;
        }
    }
    Ok(())
}

/// The device's end. Its host may go away and come back.
pub struct HostLink {
    link: watch::Sender<Option<Mux>>,
    runs: watch::Sender<usize>,
}

impl HostLink {
    async fn ask(&self, words: &Ask) -> anyhow::Result<(Stream, Answer)> {
        let mut link = self.link.subscribe();
        let there = link.wait_for(|link| link.as_ref().is_some_and(|mux| !mux.end.is_over()));
        let mux = match tokio::time::timeout(HOST_WAIT, there).await {
            Ok(Ok(mux)) => mux.clone(),
            _ => None,
        };
        ask(&mux.ok_or_else(|| anyhow!("the computer that made this device does not answer"))?, words).await
    }

    pub async fn open(&self, sealed: Sealed) -> anyhow::Result<Vec<u8>> {
        let (_, answer) = self.ask(&Ask::Open(sealed)).await?;
        Ok(STANDARD.decode(answer.opened)?)
    }

    pub fn tell_runs(&self, count: usize) {
        self.runs.send_replace(count);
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
    use std::net::Ipv4Addr;
    use std::path::Path;

    use tokio::net::{TcpListener, UnixListener, UnixStream};

    use super::*;

    fn socket(data_dir: &Path) -> PathBuf {
        data_dir.join("host.sock")
    }

    impl HostLink {
        pub fn new() -> Arc<Self> {
            Arc::new(HostLink { link: watch::channel(None).0, runs: watch::channel(0).0 })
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

        async fn carry(&self, mut from: TcpStream) -> anyhow::Result<()> {
            let (mut stream, _) = self.ask(&Ask::ControlPlane).await?;
            tokio::io::copy_bidirectional(&mut from, &mut stream).await?;
            Ok(())
        }
    }

    /// Carries every connection to the control plane's port in the device over the link.
    pub(super) async fn carry_all(host: Arc<HostLink>, listener: TcpListener) {
        while let Ok((connection, from)) = listener.accept().await {
            if !from.ip().is_loopback() {
                continue;
            }
            let host = host.clone();
            tokio::spawn(async move { host.carry(connection).await });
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
        tokio::spawn(carry_all(host.clone(), control));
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
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn credential(vault_key: &str) -> Sealed {
        let ciphertext = encrypt_harness_credential(vault_key, "sk-secret", None).unwrap();
        Sealed::Credential(LeaseCredential { profile_id: "p".into(), kind: "api_key".into(), env_var: "ANTHROPIC_API_KEY".into(), ciphertext })
    }

    fn join(shared: &Arc<Shared>, device: &Arc<HostLink>) -> (End, Arc<AtomicUsize>) {
        let (host, inside) = pair(End::default());
        let (end, runs) = (host.end.clone(), Arc::new(AtomicUsize::new(0)));
        let (serving, counted) = (shared.clone(), runs.clone());
        tokio::spawn(async move { serve(&serving, host, &counted).await });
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
        tokio::spawn(inside::carry_all(device.clone(), listener));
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
