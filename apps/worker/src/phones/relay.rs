use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const ADB_PORT: u16 = 5037;
const PORT_ENV: &str = "ANDROID_ADB_SERVER_PORT";
const MAX_REQUEST: usize = 0xffff;
const START_LIMIT: Duration = Duration::from_secs(15);
const LOOK_AGAIN: Duration = Duration::from_millis(500);
/// Lists in a binary form this relay does not filter; without it adb asks for the text form.
const UNFILTERED: &str = "devicetracker_proto_format";
const NOT_ATTACHED: &str = "this phone or emulator is not attached to this run; attach one first: ap device attach --needs android-device";
const NONE_ATTACHED: &str = "no phone or emulator is attached to this run; attach one first: ap device attach --needs android-device";

/// What the relay asks about the devices adb knows and tells about their use.
#[async_trait::async_trait]
pub trait Watching: Send + Sync {
    /// Whether this is an emulator, for tools that ask for one or for a real phone.
    fn emulated(&self, serial: &str) -> bool;
    /// A tool is about to start this service on a phone the run holds. Nothing reaches the phone before it returns.
    async fn starts(&self, serial: &str, service: &str);
    async fn ended(&self, serial: &str, service: &str);
}

/// One run's own adb server address: it shows what the run holds and the emulators it started itself, and nothing else.
pub struct Relay {
    pub port: u16,
    view: Arc<View>,
    stop: CancellationToken,
}

struct View {
    server: SocketAddr,
    adb: PathBuf,
    held: Mutex<HashMap<String, CancellationToken>>,
    /// The emulators that announced themselves here because the run started them, and whether adb has listed each since.
    own: Mutex<HashMap<String, bool>>,
    changed: watch::Sender<()>,
    watching: Arc<dyn Watching>,
}

/// The device a request is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pick {
    Serial(String),
    Id(String),
    Any,
    Usb,
    Local,
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    /// Stops the shared server, which other runs and the user need.
    Kill,
    Devices { long: bool },
    Track { long: bool },
    Features,
    /// What follows on this connection goes to one device.
    Transport { pick: Pick, numbered: bool },
    Device { pick: Pick, ask: String },
    /// A started emulator announces itself with the number its adb daemon listens on.
    Emulator { port: u16 },
    Unsupported,
    Through,
}

const DEVICE_ASKS: [&str; 9] = ["forward:", "killforward:", "killforward-all", "list-forward", "get-state", "get-serialno", "get-devpath", "features", "wait-for-"];

/// A serial may be an address with a port, so the first colon does not always end it.
fn split_serial(text: &str) -> Option<(&str, &str)> {
    let (first, rest) = text.split_once(':')?;
    match rest.split_once(':') {
        Some((port, _)) if !port.is_empty() && port.bytes().all(|digit| digit.is_ascii_digit()) => Some((&text[..first.len() + 1 + port.len()], &rest[port.len() + 1..])),
        _ => Some((first, rest)),
    }
}

fn pick(kind: &str) -> Option<Pick> {
    Some(match kind {
        "any" => Pick::Any,
        "usb" => Pick::Usb,
        "local" => Pick::Local,
        _ => return None,
    })
}

fn read(request: &str) -> Request {
    let device = |pick: Pick, ask: &str| Request::Device { pick, ask: ask.to_owned() };
    if let Some(rest) = request.strip_prefix("host-serial:") {
        return split_serial(rest).map_or(Request::Unsupported, |(serial, ask)| device(Pick::Serial(serial.into()), ask));
    }
    if let Some((id, ask)) = request.strip_prefix("host-transport-id:").and_then(|rest| rest.split_once(':')) {
        return device(Pick::Id(id.into()), ask);
    }
    for (prefix, pick) in [("host-usb:", Pick::Usb), ("host-local:", Pick::Local)] {
        if let Some(ask) = request.strip_prefix(prefix) {
            return device(pick, ask);
        }
    }
    let Some(ask) = request.strip_prefix("host:") else { return Request::Unsupported };
    match ask {
        "kill" => return Request::Kill,
        "devices" | "devices-l" => return Request::Devices { long: ask.ends_with("-l") },
        "track-devices" | "track-devices-l" => return Request::Track { long: ask.ends_with("-l") },
        "host-features" => return Request::Features,
        _ if ask.starts_with("track-devices-") => return Request::Unsupported,
        _ => {}
    }
    let transport = |pick: Pick, numbered: bool| Request::Transport { pick, numbered };
    if let Some(port) = ask.strip_prefix("emulator:").and_then(|port| port.parse().ok()) {
        return Request::Emulator { port };
    }
    if let Some(serial) = ask.strip_prefix("tport:serial:") {
        return transport(Pick::Serial(serial.into()), true);
    }
    if let Some(pick) = ask.strip_prefix("tport:").and_then(pick) {
        return transport(pick, true);
    }
    if let Some(id) = ask.strip_prefix("transport-id:") {
        return transport(Pick::Id(id.into()), false);
    }
    if let Some(serial) = ask.strip_prefix("transport:") {
        return transport(Pick::Serial(serial.into()), false);
    }
    if let Some(pick) = ask.strip_prefix("transport-").and_then(pick) {
        return transport(pick, false);
    }
    if DEVICE_ASKS.iter().any(|known| ask.starts_with(known)) {
        return device(Pick::Any, ask);
    }
    Request::Through
}

struct Line {
    text: String,
    serial: String,
    id: Option<String>,
}

fn lines(list: &str) -> Vec<Line> {
    list.lines()
        .filter_map(|text| {
            let serial = text.split_whitespace().next()?.to_owned();
            let id = text.split_whitespace().find_map(|word| word.strip_prefix("transport_id:")).map(str::to_owned);
            Some(Line { text: text.to_owned(), serial, id })
        })
        .collect()
}

async fn read_framed(from: &mut (impl AsyncRead + Unpin)) -> std::io::Result<String> {
    let mut length = [0; 4];
    from.read_exact(&mut length).await?;
    let length = std::str::from_utf8(&length).ok().and_then(|length| usize::from_str_radix(length, 16).ok()).filter(|length| *length <= MAX_REQUEST);
    let mut text = vec![0; length.ok_or(std::io::ErrorKind::InvalidData)?];
    from.read_exact(&mut text).await?;
    String::from_utf8(text).map_err(|_| std::io::ErrorKind::InvalidData.into())
}

fn framed(text: &str) -> Vec<u8> {
    [format!("{:04x}", text.len()).as_bytes(), text.as_bytes()].concat()
}

async fn refuse(client: &mut TcpStream, why: &str) -> std::io::Result<()> {
    client.write_all(&[b"FAIL".as_slice(), &framed(why)].concat()).await
}

async fn okay(from: &mut TcpStream) -> std::io::Result<Result<(), String>> {
    let mut status = [0; 4];
    from.read_exact(&mut status).await?;
    Ok(if &status == b"OKAY" { Ok(()) } else { Err(read_framed(from).await.unwrap_or_default()) })
}

impl View {
    /// Whether the run may use this device.
    fn shows(&self, serial: &str) -> bool {
        self.held.lock().unwrap_or_else(|p| p.into_inner()).contains_key(serial) || self.own.lock().unwrap_or_else(|p| p.into_inner()).contains_key(serial)
    }

    /// Forgets an own emulator that stopped: the next one with its port may be somebody else's.
    fn listed(&self, lines: &[Line]) {
        self.own.lock().unwrap_or_else(|p| p.into_inner()).retain(|serial, seen| {
            let there = lines.iter().any(|line| line.serial == *serial);
            let keep = there || !*seen;
            *seen |= there;
            keep
        });
    }

    fn hold(&self, serial: &str) -> Option<CancellationToken> {
        self.held.lock().unwrap_or_else(|p| p.into_inner()).get(serial).cloned()
    }

    async fn connect(&self, request: &str) -> std::io::Result<TcpStream> {
        let mut server = match TcpStream::connect(self.server).await {
            Ok(server) => server,
            Err(_) => {
                let options = autopilot_worker_kit::command::CommandOptions { timeout: Some(START_LIMIT), ..Default::default() };
                autopilot_worker_kit::command::output(&self.adb.display().to_string(), &["start-server"], options).await;
                TcpStream::connect(self.server).await?
            }
        };
        server.set_nodelay(true)?;
        server.write_all(&framed(request)).await?;
        Ok(server)
    }

    /// Asks adb's server something it answers with one text.
    async fn ask(&self, request: &str) -> std::io::Result<Result<String, String>> {
        let mut server = self.connect(request).await?;
        Ok(match okay(&mut server).await? {
            Ok(()) => Ok(read_framed(&mut server).await?),
            Err(why) => Err(why),
        })
    }

    async fn list(&self) -> std::io::Result<Vec<Line>> {
        let list = lines(&self.ask("host:devices-l").await?.unwrap_or_default());
        self.listed(&list);
        Ok(list.into_iter().filter(|line| self.shows(&line.serial)).collect())
    }

    /// Whether no device has this serial, so an emulator that is still starting may get it.
    async fn unknown(&self, pick: &Pick) -> std::io::Result<bool> {
        let Pick::Serial(serial) = pick else { return Ok(false) };
        let list = self.ask("host:devices").await?.unwrap_or_default();
        Ok(lines(&list).iter().all(|line| line.serial != *serial))
    }

    /// The one device a request is for, or why there is none.
    async fn find(&self, pick: &Pick) -> std::io::Result<Result<String, String>> {
        if let Pick::Serial(serial) = pick {
            return Ok(if self.shows(serial) { Ok(serial.clone()) } else { Err(NOT_ATTACHED.into()) });
        }
        let fits = |line: &Line| match pick {
            Pick::Id(id) => line.id.as_ref() == Some(id),
            Pick::Usb => !self.watching.emulated(&line.serial),
            Pick::Local => self.watching.emulated(&line.serial),
            Pick::Any | Pick::Serial(_) => true,
        };
        let mut found: Vec<String> = self.list().await?.into_iter().filter(fits).map(|line| line.serial).collect();
        Ok(match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(NONE_ATTACHED.into()),
            _ => Err("more than one device/emulator".into()),
        })
    }
}

/// Copies both ways until either side is done or the hold on the phone ends.
async fn join(mut client: TcpStream, mut server: TcpStream, hold: Option<CancellationToken>) {
    let ended = async {
        match &hold {
            Some(hold) => hold.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut client, &mut server) => {}
        () = ended => {}
    }
}

async fn serve(view: Arc<View>, mut client: TcpStream) -> std::io::Result<()> {
    client.set_nodelay(true)?;
    let request = read_framed(&mut client).await?;
    match read(&request) {
        Request::Kill => client.write_all(b"OKAY").await,
        Request::Unsupported => refuse(&mut client, "not available through a run's own adb address").await,
        Request::Emulator { port } => {
            view.own.lock().unwrap_or_else(|p| p.into_inner()).insert(format!("emulator-{}", port.saturating_sub(1)), false);
            let server = view.connect(&request).await?;
            let _ = view.changed.send(());
            join(client, server, None).await;
            Ok(())
        }
        Request::Through => {
            let server = view.connect(&request).await?;
            join(client, server, None).await;
            Ok(())
        }
        Request::Features => {
            let features = view.ask(&request).await?.unwrap_or_default();
            let kept: Vec<&str> = features.split(',').filter(|feature| *feature != UNFILTERED).collect();
            client.write_all(&[b"OKAY".as_slice(), &framed(&kept.join(","))].concat()).await
        }
        Request::Devices { long } => {
            let text = shown(&view, &view.ask(if long { "host:devices-l" } else { "host:devices" }).await?.unwrap_or_default());
            client.write_all(&[b"OKAY".as_slice(), &framed(&text)].concat()).await
        }
        Request::Track { .. } => track(&view, client, &request).await,
        Request::Transport { pick, numbered } => transport(&view, client, &pick, numbered).await,
        Request::Device { pick, ask } => device(&view, client, pick, &ask).await,
    }
}

/// The part of adb's list of devices that is for this run.
fn shown(view: &View, list: &str) -> String {
    let lines = lines(list);
    view.listed(&lines);
    of_run(view, lines)
}

fn of_run(view: &View, lines: Vec<Line>) -> String {
    lines.into_iter().filter(|line| view.shows(&line.serial)).map(|line| line.text + "\n").collect()
}

async fn track(view: &View, mut client: TcpStream, request: &str) -> std::io::Result<()> {
    let mut changed = view.changed.subscribe();
    let mut server = view.connect(request).await?;
    if let Err(why) = okay(&mut server).await? {
        return refuse(&mut client, &why).await;
    }
    client.write_all(b"OKAY").await?;
    let (mut leaving, mut client) = client.into_split();
    let (lists, mut incoming) = tokio::sync::mpsc::channel(8);
    let reading = tokio::spawn(async move {
        while let Ok(list) = read_framed(&mut server).await {
            if lists.send(list).await.is_err() {
                return;
            }
        }
    });
    let mut last = String::new();
    let mut told: Option<String> = None;
    let mut gone = [0; 1];
    loop {
        tokio::select! {
            next = incoming.recv() => match next {
                Some(next) => last = next,
                None => break,
            },
            Ok(()) = changed.changed() => {}
            _ = leaving.read(&mut gone) => break,
        }
        let text = shown(view, &last);
        if told.as_ref() != Some(&text) {
            client.write_all(&framed(&text)).await?;
            told = Some(text);
        }
    }
    reading.abort();
    Ok(())
}

async fn transport(view: &View, mut client: TcpStream, pick: &Pick, numbered: bool) -> std::io::Result<()> {
    let serial = match view.find(pick).await? {
        Ok(serial) => serial,
        Err(why) => return refuse(&mut client, &why).await,
    };
    let hold = view.hold(&serial);
    let mut server = view.connect(&if numbered { format!("host:tport:serial:{serial}") } else { format!("host:transport:{serial}") }).await?;
    if let Err(why) = okay(&mut server).await? {
        return refuse(&mut client, &why).await;
    }
    let mut answer = b"OKAY".to_vec();
    if numbered {
        let mut id = [0; 8];
        server.read_exact(&mut id).await?;
        answer.extend(id);
    }
    client.write_all(&answer).await?;
    let service = read_framed(&mut client).await?;
    if hold.is_none() {
        server.write_all(&framed(&service)).await?;
        join(client, server, None).await;
        return Ok(());
    }
    view.watching.starts(&serial, &service).await;
    if hold.as_ref().is_some_and(|hold| !hold.is_cancelled()) && server.write_all(&framed(&service)).await.is_ok() {
        join(client, server, hold).await;
    }
    view.watching.ended(&serial, &service).await;
    Ok(())
}

async fn device(view: &View, mut client: TcpStream, pick: Pick, ask: &str) -> std::io::Result<()> {
    if ask == "list-forward" {
        let all = view.ask("host:list-forward").await?.unwrap_or_default();
        return client.write_all(&[b"OKAY".as_slice(), &framed(&of_run(view, lines(&all)))].concat()).await;
    }
    if ask == "killforward-all" {
        for line in lines(&view.ask("host:list-forward").await?.unwrap_or_default()).into_iter().filter(|line| view.shows(&line.serial)) {
            let local = line.text.split_whitespace().nth(1).unwrap_or_default();
            okay(&mut view.connect(&format!("host-serial:{}:killforward:{local}", line.serial)).await?).await?.ok();
        }
        return client.write_all(b"OKAYOKAY").await;
    }
    let mut found = view.find(&pick).await?;
    if ask.starts_with("wait-for-") {
        while found.as_ref().is_err_and(|why| why == NONE_ATTACHED) || found.is_err() && view.unknown(&pick).await? {
            let mut byte = [0; 1];
            if !matches!(tokio::time::timeout(LOOK_AGAIN, client.peek(&mut byte)).await, Err(_) | Ok(Ok(1..))) {
                return Ok(());
            }
            found = view.find(&pick).await?;
        }
    }
    match found {
        Ok(serial) => {
            let server = view.connect(&format!("host-serial:{serial}:{ask}")).await?;
            join(client, server, view.hold(&serial)).await;
            Ok(())
        }
        Err(why) => refuse(&mut client, &why).await,
    }
}

/// Where adb's own server listens on this computer.
pub fn server_address() -> SocketAddr {
    let port = autopilot_worker_kit::env::raw_var(PORT_ENV).and_then(|port| port.trim().parse().ok()).unwrap_or(ADB_PORT);
    SocketAddr::from(([127, 0, 0, 1], port))
}

impl Relay {
    pub async fn open(server: SocketAddr, adb: PathBuf, watching: Arc<dyn Watching>) -> std::io::Result<Relay> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let view = Arc::new(View { server, adb, held: Mutex::default(), own: Mutex::default(), changed: watch::channel(()).0, watching });
        let relay = Relay { port: listener.local_addr()?.port(), view: view.clone(), stop: CancellationToken::new() };
        let stop = relay.stop.clone();
        tokio::spawn(async move {
            loop {
                let client = tokio::select! {
                    client = listener.accept() => client,
                    () = stop.cancelled() => return,
                };
                let Ok((client, _)) = client else { continue };
                let (view, stop) = (view.clone(), stop.clone());
                tokio::spawn(async move {
                    tokio::select! {
                        _ = serve(view, client) => {}
                        () = stop.cancelled() => {}
                    }
                });
            }
        });
        Ok(relay)
    }

    /// The variables that send a run's `adb`, and what uses it, to this address.
    pub fn env(&self) -> Vec<(String, String)> {
        vec![("ADB_SERVER_SOCKET".into(), format!("tcp:127.0.0.1:{}", self.port)), (PORT_ENV.into(), self.port.to_string())]
    }

    pub fn show(&self, serial: &str) {
        self.view.held.lock().unwrap_or_else(|p| p.into_inner()).entry(serial.into()).or_default();
        let _ = self.view.changed.send(());
    }

    /// Cuts everything that still talks to this phone and shows it no longer.
    pub fn hide(&self, serial: &str) {
        if let Some(hold) = self.view.held.lock().unwrap_or_else(|p| p.into_inner()).remove(serial) {
            hold.cancel();
        }
        let _ = self.view.changed.send(());
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.cancel();
        for hold in self.view.held.lock().unwrap_or_else(|p| p.into_inner()).values() {
            hold.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "MINE    device usb:1-1 transport_id:1\nOTHER    device usb:1-2 transport_id:2\nemulator-5554    device transport_id:3\n";
    const FORWARDS: &str = "MINE tcp:1 tcp:1\nOTHER tcp:2 tcp:2\n";

    /// Stands in for adb's own server and writes down what it was asked.
    #[derive(Default)]
    struct Adb {
        asked: Mutex<Vec<String>>,
        noted: Mutex<Vec<String>>,
    }

    impl Adb {
        async fn serve(self: Arc<Self>, mut client: TcpStream) -> std::io::Result<()> {
            let request = read_framed(&mut client).await?;
            self.asked.lock().unwrap().push(request.clone());
            client.write_all(b"OKAY").await?;
            match request.as_str() {
                "host:devices-l" | "host:devices" => client.write_all(&framed(LIST)).await,
                "host:track-devices-l" => {
                    client.write_all(&framed(LIST)).await?;
                    std::future::pending().await
                }
                "host:list-forward" => client.write_all(&framed(FORWARDS)).await,
                "host:host-features" => client.write_all(&framed("shell_v2,devicetracker_proto_format,cmd")).await,
                "host:version" => client.write_all(&framed("0029")).await,
                _ if request.starts_with("host-serial:") => client.write_all(b"OKAY").await,
                _ => {
                    if request.starts_with("host:tport:") {
                        client.write_all(&7u64.to_le_bytes()).await?;
                    }
                    let service = read_framed(&mut client).await?;
                    self.asked.lock().unwrap().push(service);
                    client.write_all(b"OKAYhello").await?;
                    client.read_u8().await.map(drop)
                }
            }
        }

        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut self.asked.lock().unwrap())
        }
    }

    #[async_trait::async_trait]
    impl Watching for Adb {
        fn emulated(&self, serial: &str) -> bool {
            serial.starts_with("emulator-")
        }

        async fn starts(&self, serial: &str, service: &str) {
            assert!(!self.asked.lock().unwrap().iter().any(|asked| asked == service), "nothing reaches the phone before it is noted");
            self.noted.lock().unwrap().push(format!("+{serial} {service}"));
        }

        async fn ended(&self, serial: &str, service: &str) {
            self.noted.lock().unwrap().push(format!("-{serial} {service}"));
        }
    }

    async fn open() -> (Arc<Adb>, Relay) {
        let adb = Arc::new(Adb::default());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = adb.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(server.clone().serve(client));
            }
        });
        let relay = Relay::open(address, "adb".into(), adb.clone()).await.unwrap();
        (adb, relay)
    }

    async fn say(relay: &Relay, request: &str) -> (TcpStream, Result<(), String>) {
        let mut client = TcpStream::connect(("127.0.0.1", relay.port)).await.unwrap();
        client.write_all(&framed(request)).await.unwrap();
        let answer = okay(&mut client).await.unwrap();
        (client, answer)
    }

    async fn text(relay: &Relay, request: &str) -> String {
        let (mut client, answer) = say(relay, request).await;
        answer.unwrap();
        read_framed(&mut client).await.unwrap()
    }

    #[tokio::test]
    async fn a_run_sees_the_phones_it_holds_and_its_own_emulators_and_nothing_else() {
        let (adb, relay) = open().await;
        assert_eq!(text(&relay, "host:devices-l").await, "");
        assert_eq!(say(&relay, "host:transport:emulator-5554").await.1, Err(NOT_ATTACHED.into()));
        say(&relay, "host:emulator:5555").await.1.unwrap();
        assert_eq!(text(&relay, "host:devices-l").await, "emulator-5554    device transport_id:3\n");
        assert_eq!(say(&relay, "host:transport:MINE").await.1, Err(NOT_ATTACHED.into()));
        assert_eq!(say(&relay, "host:tport:usb").await.1, Err(NONE_ATTACHED.into()));

        relay.show("MINE");
        assert_eq!(text(&relay, "host:devices").await.lines().count(), 2);
        assert_eq!(text(&relay, "host:list-forward").await, "MINE tcp:1 tcp:1\n");
        for other in ["host:transport:OTHER", "host-serial:OTHER:forward:tcp:3;tcp:3", "host:tport:serial:OTHER"] {
            assert_eq!(say(&relay, other).await.1, Err(NOT_ATTACHED.into()), "{other}");
        }
        assert_eq!(say(&relay, "host:transport-id:2").await.1, Err(NONE_ATTACHED.into()));
        assert_eq!(say(&relay, "host:transport-any").await.1, Err("more than one device/emulator".into()));
        assert!(!adb.asked().iter().any(|asked| asked.contains("OTHER")));
        assert_eq!(say(&relay, "host:killforward-all").await.1, Ok(()));
        assert!(adb.asked().contains(&"host-serial:MINE:killforward:tcp:1".to_owned()));
        assert_eq!(text(&relay, "host:version").await, "0029");
        assert_eq!(text(&relay, "host:host-features").await, "shell_v2,cmd");
    }

    #[tokio::test]
    async fn plain_adb_reaches_the_held_phone_while_an_emulator_of_someone_else_runs() {
        let (_adb, relay) = open().await;
        relay.show("MINE");
        for plain in ["host:tport:any", "host:transport-any", "host:get-state"] {
            assert_eq!(say(&relay, plain).await.1, Ok(()), "{plain}");
        }
        say(&relay, "host:emulator:5555").await.1.unwrap();
        assert_eq!(say(&relay, "host:tport:any").await.1, Err("more than one device/emulator".into()), "its own emulator counts, as with any adb");
    }

    #[tokio::test]
    async fn a_run_that_stops_adb_does_not_stop_it_for_others() {
        let (adb, relay) = open().await;
        assert_eq!(say(&relay, "host:kill").await.1, Ok(()));
        assert_eq!(adb.asked(), [""; 0]);
    }

    #[tokio::test]
    async fn what_runs_on_a_phone_is_noted_first_and_cut_when_the_hold_ends() {
        let (adb, relay) = open().await;
        relay.show("MINE");
        let (mut client, answer) = say(&relay, "host:tport:usb").await;
        answer.unwrap();
        assert_eq!(client.read_u64_le().await.unwrap(), 7);
        client.write_all(&framed("exec:cmd package install")).await.unwrap();
        let mut said = [0; 9];
        client.read_exact(&mut said).await.unwrap();
        assert_eq!(&said, b"OKAYhello");
        relay.hide("MINE");
        assert_eq!(client.read(&mut said).await.unwrap_or(0), 0, "the hold is over");
        assert_eq!(*adb.noted.lock().unwrap(), ["+MINE exec:cmd package install", "-MINE exec:cmd package install"]);
        assert_eq!(say(&relay, "host:transport:MINE").await.1, Err(NOT_ATTACHED.into()));
    }

    #[tokio::test]
    async fn a_tool_that_follows_the_list_hears_when_a_phone_comes_and_goes() {
        let (_adb, relay) = open().await;
        let (mut client, answer) = say(&relay, "host:track-devices-l").await;
        answer.unwrap();
        assert!(!read_framed(&mut client).await.unwrap().contains("MINE"));
        relay.show("MINE");
        assert!(read_framed(&mut client).await.unwrap().contains("MINE"));
        relay.hide("MINE");
        assert!(!read_framed(&mut client).await.unwrap().contains("MINE"));
    }

    #[tokio::test]
    async fn an_emulator_with_the_port_of_one_the_run_stopped_is_not_the_runs() {
        let (_adb, relay) = open().await;
        say(&relay, "host:emulator:5555").await.1.unwrap();
        relay.view.listed(&[]);
        assert!(relay.view.shows("emulator-5554"), "adb has not listed it yet");
        relay.view.listed(&lines(LIST));
        relay.view.listed(&[]);
        assert!(!relay.view.shows("emulator-5554"));
    }

    #[test]
    fn a_serial_that_is_an_address_keeps_its_port() {
        assert_eq!(read("host-serial:192.168.1.9:5555:get-state"), Request::Device { pick: Pick::Serial("192.168.1.9:5555".into()), ask: "get-state".into() });
        assert_eq!(read("host-serial:SERIAL1:forward:tcp:1;tcp:2"), Request::Device { pick: Pick::Serial("SERIAL1".into()), ask: "forward:tcp:1;tcp:2".into() });
        assert_eq!(read("host:track-devices-proto-binary"), Request::Unsupported);
    }
}
