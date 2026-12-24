//! Phones on other computers, as the run's own adb address shows them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::relay::{framed, lines, okay, read_framed, Line};

const CONNECT_AGAIN: Duration = Duration::from_secs(2);
/// How long a tool waits for the first word of the other computer.
const FIRST_WORD: Duration = Duration::from_secs(12);
/// The numbers adb gives its devices start here for another computer's, far above those of the own ones.
const NUMBERS: u64 = 1 << 24;

pub trait Conn: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Conn for T {}

/// The way to another computer where the run holds phones.
#[async_trait::async_trait]
pub trait Way: Send + Sync {
    /// Connects to the run's own adb address there.
    async fn adb(&self) -> Result<Box<dyn Conn>, String>;
    /// Opens a port there that leads to this port here, or gives the one that already does.
    async fn back(&self, here: u16) -> Result<u16, String>;
    /// The ports `back` opened there, and where each leads here.
    fn here(&self) -> HashMap<u16, u16>;
}

/// A phone's name in the run's adb, and what the adb of its own computer calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub serial: String,
    pub address: String,
}

/// A port here that leads to one on the phone.
struct Forward {
    serial: String,
    here: u16,
    there: String,
    _open: DropGuard,
}

/// Another computer with phones of the run.
pub struct Far {
    pub way: Arc<dyn Way>,
    first_number: u64,
    phones: Mutex<Vec<Name>>,
    listed: Mutex<Vec<Line>>,
    forwards: Mutex<Vec<Forward>>,
    /// Set once the other computer said what it has, or could not be reached.
    heard: watch::Sender<bool>,
    problem: Mutex<Option<String>>,
    stop: CancellationToken,
}

fn lock<T>(place: &Mutex<T>) -> MutexGuard<'_, T> {
    place.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Drop for Far {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Far {
    /// Starts to follow the phones there; `changed` hears when their list does. `place` tells this computer from the run's others.
    pub fn open(way: Arc<dyn Way>, place: u64, phones: Vec<Name>, changed: watch::Sender<()>) -> Arc<Far> {
        let far = Arc::new(Far {
            way,
            first_number: NUMBERS * (place + 1),
            phones: Mutex::new(phones),
            listed: Mutex::default(),
            forwards: Mutex::default(),
            heard: watch::channel(false).0,
            problem: Mutex::default(),
            stop: CancellationToken::new(),
        });
        let (weak, way, stop) = (Arc::downgrade(&far), far.way.clone(), far.stop.clone());
        let told = move |list: Result<String, String>| {
            let Some(far) = weak.upgrade() else { return };
            let (list, problem) = match list {
                Ok(list) => (lines(&list), None),
                Err(problem) => (Vec::new(), Some(problem)),
            };
            *lock(&far.listed) = list;
            *lock(&far.problem) = problem;
            far.heard.send_replace(true);
            let _ = changed.send(());
        };
        tokio::spawn(async move {
            let following = async {
                loop {
                    let problem = follow(way.as_ref(), &told).await.unwrap_or_else(|err| err);
                    told(Err(problem));
                    tokio::time::sleep(CONNECT_AGAIN).await;
                }
            };
            tokio::select! {
                () = following => {}
                () = stop.cancelled() => {}
            }
        });
        far
    }

    /// The phones the run holds there now. What led to one it no longer holds is closed.
    pub fn hold(&self, phones: Vec<Name>) {
        lock(&self.forwards).retain(|forward| phones.iter().any(|phone| phone.serial == forward.serial));
        *lock(&self.phones) = phones;
    }

    pub async fn heard(&self) {
        let _ = tokio::time::timeout(FIRST_WORD, self.heard.subscribe().wait_for(|heard| *heard)).await;
    }

    pub fn problem(&self) -> Option<String> {
        lock(&self.problem).clone()
    }

    /// The phone a tool names, by either of its names.
    pub fn named(&self, serial: &str) -> Option<Name> {
        lock(&self.phones).iter().find(|phone| phone.serial == serial || phone.address == serial).cloned()
    }

    /// The list of the other computer, with the names and numbers the run's adb knows them by.
    pub fn lines(&self) -> Vec<Line> {
        let phones = lock(&self.phones).clone();
        let renamed = |line: &Line| {
            let phone = phones.iter().find(|phone| phone.address == line.serial)?;
            let id = line.id.as_ref().and_then(|id| id.parse().ok()).map(|id: u64| self.number(id).to_string());
            let mut text = line.text.replacen(&line.serial, &phone.serial, 1);
            if let (Some(before), Some(id)) = (&line.id, &id) {
                text = text.replace(&format!("transport_id:{before}"), &format!("transport_id:{id}"));
            }
            Some(Line { text, serial: phone.serial.clone(), id, emulated: line.serial.starts_with("emulator-") })
        };
        lock(&self.listed).iter().filter_map(renamed).collect()
    }

    pub fn number(&self, there: u64) -> u64 {
        self.first_number + there
    }

    /// Opens `port`, or any free one for 0, and leads each connection to `there` on the phone.
    pub async fn forward(&self, phone: &Name, port: u16, there: &str) -> Result<u16, String> {
        self.unforward(port);
        let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|err| format!("cannot bind listener: {err}"))?;
        let here = listener.local_addr().map_err(|err| err.to_string())?.port();
        let open = self.stop.child_token();
        let (stop, way, phone, service) = (open.clone(), self.way.clone(), phone.clone(), there.to_owned());
        lock(&self.forwards).push(Forward { serial: phone.serial.clone(), here, there: there.to_owned(), _open: open.drop_guard() });
        tokio::spawn(async move {
            loop {
                let mut client = tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((client, _)) => client,
                        Err(_) => continue,
                    },
                    () = stop.cancelled() => return,
                };
                let (way, address, service, stop) = (way.clone(), phone.address.clone(), service.clone(), stop.clone());
                tokio::spawn(async move {
                    let leading = async {
                        let mut there = way.adb().await?;
                        for request in [format!("host:transport:{address}"), service] {
                            there.write_all(&framed(&request)).await.map_err(|err| err.to_string())?;
                            okay(&mut there).await.map_err(|err| err.to_string())??;
                        }
                        tokio::io::copy_bidirectional(&mut client, &mut there).await.map_err(|err| err.to_string())
                    };
                    tokio::select! {
                        _ = leading => {}
                        () = stop.cancelled() => {}
                    }
                });
            }
        });
        Ok(here)
    }

    pub fn forwards_port(&self, here: u16) -> bool {
        lock(&self.forwards).iter().any(|forward| forward.here == here)
    }

    pub fn unforward(&self, here: u16) -> bool {
        let mut forwards = lock(&self.forwards);
        let before = forwards.len();
        forwards.retain(|forward| forward.here != here);
        forwards.len() < before
    }

    pub fn unforward_all(&self) {
        lock(&self.forwards).clear();
    }

    /// The forwarded ports as adb lists them.
    pub fn forwards(&self) -> String {
        lock(&self.forwards).iter().map(|forward| format!("{} tcp:{} {}\n", forward.serial, forward.here, forward.there)).collect()
    }
}

/// Passes on every list of devices from there until the connection ends, and says why it did.
async fn follow(way: &dyn Way, told: &impl Fn(Result<String, String>)) -> Result<String, String> {
    let mut there = way.adb().await?;
    let lost = |err: std::io::Error| err.to_string();
    there.write_all(&framed("host:track-devices-l")).await.map_err(lost)?;
    okay(&mut there).await.map_err(lost)??;
    while let Ok(list) = read_framed(&mut there).await {
        told(Ok(list));
    }
    Ok("the connection was lost".into())
}

/// Rewrites the ports in the list that `adb reverse --list` gives, from those there to those here.
pub fn local_ports(list: &str, here: &HashMap<u16, u16>) -> String {
    let word = |word: &str| match word.strip_prefix("tcp:").and_then(|port| port.parse().ok()).and_then(|port: u16| here.get(&port)) {
        Some(port) => format!("tcp:{port}"),
        None => word.to_owned(),
    };
    let line = |line: &str| {
        let words: Vec<&str> = line.split(' ').collect();
        let last = words.len().saturating_sub(1);
        words.iter().enumerate().map(|(at, text)| if at == last { word(text) } else { (*text).to_owned() }).collect::<Vec<_>>().join(" ")
    };
    list.lines().map(|text| line(text) + "\n").collect()
}
