//! Serves links to runs on other computers: what `ap device exec`, `shell`, `cp` and `forward` ask of this one.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::reach::{DeviceLink, ReachAnswer, ReachAsk, ReachBack, ReachCommand, TerminalSize};
use autopilot_contracts::worker::WorkspaceExecResult;
use autopilot_reach::files::{named, pack, place, unpack};
use autopilot_reach::frames::{hear, receive, say, send, Frame, CHUNK};
use autopilot_reach::mux::{Mux, Stream};
use autopilot_reach::wire::{self, End};
use autopilot_worker_kit::env::Env;
use autopilot_worker_kit::paths::{expand_home, home_dir};
use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, OnceCell};
use tokio_util::task::TaskTracker;

use crate::guarded::Guarded;
use crate::phones::{Phones, RunPhones};
use crate::state::Shared;

/// How long older work of a run may take to end before a newer turn starts.
const END_LIMIT: Duration = Duration::from_secs(5);
/// Output that still comes after a command ended, from something it left running.
const LAST_OUTPUT: Duration = Duration::from_secs(1);

struct Open {
    run_id: String,
    lease_id: String,
    end: End,
    work: TaskTracker,
}

/// The links this computer serves.
#[derive(Default)]
pub struct Links(Mutex<HashMap<String, Open>>);

impl Links {
    fn open(&self) -> std::sync::MutexGuard<'_, HashMap<String, Open>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Ends what the run's other leases still have here.
    async fn end_older(&self, run_id: &str, lease_id: &str) -> bool {
        let older: Vec<TaskTracker> = {
            let open = self.open();
            let older = open.values().filter(|link| link.run_id == run_id && link.lease_id != lease_id);
            older
                .map(|link| {
                    link.end.over("the run has a newer turn");
                    link.work.clone()
                })
                .collect()
        };
        let ended = async {
            for work in older {
                work.close();
                work.wait().await;
            }
        };
        tokio::time::timeout(END_LIMIT, ended).await.is_ok()
    }
}

struct Link {
    mux: Mux,
    work: TaskTracker,
    phones: Arc<Phones>,
    lease_id: String,
    phones_only: bool,
    /// The run's own adb address here, from when it is first needed until the link ends.
    adb: OnceCell<Option<RunPhones>>,
}

pub async fn handle(shared: &Arc<Shared>, request: DeviceLink) -> WorkspaceExecResult {
    let opened = open(shared, &request).await;
    WorkspaceExecResult {
        request_id: request.request_id,
        ok: opened.is_ok(),
        detail: opened.err().unwrap_or_default(),
        output: None,
        screenshot: None,
        checkout: None,
        exit_code: None,
    }
}

async fn open(shared: &Arc<Shared>, request: &DeviceLink) -> Result<(), String> {
    if !shared.links.end_older(&request.run_id, &request.lease_id).await {
        return Err("What an earlier turn of this run started there has not ended yet. Try again in a moment.".into());
    }
    let socket = autopilot_worker_kit::reach::dial(&shared.git.control_base, &request.url, &request.token).await?;
    let (mux, streams) = Mux::new(wire::socket(socket, End::default()), false);
    serve(shared.clone(), request, mux, streams);
    Ok(())
}

fn serve(shared: Arc<Shared>, request: &DeviceLink, mux: Mux, mut streams: mpsc::UnboundedReceiver<Stream>) {
    let work = TaskTracker::new();
    let entry = Open { run_id: request.run_id.clone(), lease_id: request.lease_id.clone(), end: mux.end.clone(), work: work.clone() };
    shared.links.open().insert(request.link_id.clone(), entry);
    let link_id = request.link_id.clone();
    let link = Arc::new(Link { mux, work: work.clone(), phones: shared.phones.clone(), lease_id: request.lease_id.clone(), phones_only: request.phones_only, adb: OnceCell::new() });
    tokio::spawn(async move {
        while let Some(stream) = streams.recv().await {
            let link = link.clone();
            work.spawn(async move {
                tokio::select! {
                    () = link.mux.end.wait() => {}
                    _ = link.answer(stream) => {}
                }
            });
        }
        work.close();
        work.wait().await;
        shared.links.open().remove(&link_id);
    });
}

async fn refuse(stream: &mut Stream, problem: impl std::fmt::Display) -> std::io::Result<()> {
    say(stream, &ReachAnswer { problem: Some(problem.to_string()), ..ReachAnswer::default() }).await
}

/// A path on this computer as an agent elsewhere writes it: from the home folder, unless it is absolute.
fn local(path: &str) -> PathBuf {
    home_dir().join(expand_home(path))
}

impl Link {
    async fn adb(&self) -> Option<&RunPhones> {
        self.adb.get_or_init(|| self.phones.join_run(&self.lease_id, None)).await.as_ref()
    }

    async fn answer(self: &Arc<Self>, mut stream: Stream) -> std::io::Result<()> {
        let ask = match hear(&mut stream).await {
            Ok(ask) => ask,
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => return refuse(&mut stream, "The worker there is too old for this; it updates itself to the latest main, or the user updates it.").await,
            Err(err) => return Err(err),
        };
        if self.phones_only && !matches!(ask, ReachAsk::Adb | ReachAsk::Listen { .. }) {
            return refuse(&mut stream, "This link is only for the phones the run holds there.").await;
        }
        match ask {
            ReachAsk::Adb => match self.adb().await {
                Some(phones) => match connect(phones.port).await {
                    Ok(socket) => join(stream, socket).await,
                    Err(err) => refuse(&mut stream, err).await,
                },
                None => refuse(&mut stream, "adb is not installed there.").await,
            },
            ReachAsk::Listen { port } => self.listen(stream, port).await,
            ask => answer_here(stream, ask, self.env()).await,
        }
    }

    async fn env(&self) -> Env {
        let mut env = autopilot_worker_kit::env::process_env();
        let path = autopilot_worker_kit::tools::toolchain_path(env.get("PATH").map_or("", String::as_str), &home_dir());
        env.insert("PATH".into(), path);
        if let Some(phones) = self.adb().await {
            env.extend(phones.env.iter().cloned());
        }
        env
    }

    async fn listen(self: &Arc<Self>, mut stream: Stream, port: u16) -> std::io::Result<()> {
        let listener = match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => listener,
            Err(err) => return refuse(&mut stream, format!("Port {port} is not free there: {err}")).await,
        };
        let port = listener.local_addr()?.port();
        say(&mut stream, &ReachAnswer { port: Some(port), ..ReachAnswer::default() }).await?;
        let mut byte = [0; 1];
        loop {
            let mut socket = tokio::select! {
                accepted = listener.accept() => accepted?.0,
                _ = stream.read(&mut byte) => return Ok(()),
            };
            let link = self.clone();
            self.work.spawn(async move {
                let back = async {
                    let mut stream = link.mux.stream().await?;
                    say(&mut stream, &ReachBack { port }).await?;
                    tokio::io::copy_bidirectional(&mut stream, &mut socket).await
                };
                tokio::select! {
                    () = link.mux.end.wait() => {}
                    _ = back => {}
                }
            });
        }
    }
}

/// Answers what needs nothing but this computer: a command, a copy or a port.
pub async fn answer_here(mut stream: Stream, ask: ReachAsk, env: impl Future<Output = Env>) -> std::io::Result<()> {
    match ask {
        ReachAsk::Exec { command, cwd, terminal } => exec(stream, command, cwd, terminal, env.await).await,
        ReachAsk::Put { path, name, folder } => {
            let target = place(&local(&path), &name);
            say(&mut stream, &ReachAnswer::default()).await?;
            match unpack(&mut stream, &target, folder).await {
                Ok(()) => say(&mut stream, &ReachAnswer { name: Some(target.display().to_string()), ..ReachAnswer::default() }).await,
                Err(err) => refuse(&mut stream, format!("{}: {err}", target.display())).await,
            }
        }
        ReachAsk::Get { path } => {
            let path = local(&path);
            match named(&path) {
                Ok((name, folder)) => {
                    say(&mut stream, &ReachAnswer { name: Some(name), folder, ..ReachAnswer::default() }).await?;
                    pack(&path, &mut stream).await
                }
                Err(err) => refuse(&mut stream, format!("{}: {err}", path.display())).await,
            }
        }
        ReachAsk::Port { port } => match connect(port).await {
            Ok(socket) => join(stream, socket).await,
            Err(err) => refuse(&mut stream, format!("Nothing there answers on port {port}: {err}")).await,
        },
        ReachAsk::Adb | ReachAsk::Listen { .. } => refuse(&mut stream, "That is not possible there.").await,
    }
}

async fn exec(mut stream: Stream, command: ReachCommand, cwd: Option<String>, terminal: Option<TerminalSize>, env: Env) -> std::io::Result<()> {
    let folder = cwd.as_deref().map_or_else(home_dir, local);
    if !folder.is_dir() {
        return refuse(&mut stream, format!("The folder {} does not exist there.", folder.display())).await;
    }
    let mut command = match command {
        ReachCommand::Shell => login(),
        ReachCommand::Line(line) => crate::investigate::shell(&line),
        ReachCommand::Program(words) => {
            let Some((program, arguments)) = words.split_first() else { return refuse(&mut stream, "Say which command to run.").await };
            let mut command = Command::new(program);
            command.args(arguments);
            command
        }
    };
    command.env_clear().envs(env).current_dir(folder);
    match Running::start(&mut command, terminal) {
        Ok(running) => {
            say(&mut stream, &ReachAnswer::default()).await?;
            running.follow(stream).await
        }
        Err(err) => refuse(&mut stream, format!("Could not start {} there: {err}", command.as_std().get_program().to_string_lossy())).await,
    }
}

fn login() -> Command {
    #[cfg(unix)]
    {
        let mut command = Command::new(autopilot_platform::pty::login_shell());
        command.arg("-l");
        command
    }
    #[cfg(not(unix))]
    Command::new("cmd")
}

async fn connect(port: u16) -> std::io::Result<TcpStream> {
    let socket = match TcpStream::connect(("127.0.0.1", port)).await {
        Ok(socket) => socket,
        Err(first) => TcpStream::connect(("::1", port)).await.map_err(|_| first)?,
    };
    socket.set_nodelay(true)?;
    Ok(socket)
}

async fn join(mut stream: Stream, mut socket: TcpStream) -> std::io::Result<()> {
    say(&mut stream, &ReachAnswer::default()).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut socket).await.map(drop)
}

/// A command in a terminal leads its own session, which hangs up when the terminal closes.
#[cfg(unix)]
struct Session {
    child: Child,
    terminal: autopilot_platform::pty::Pty,
}

#[cfg(unix)]
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(leader) = self.child.id() {
            for signal in [libc::SIGHUP, libc::SIGKILL] {
                autopilot_platform::groups::signal_group(leader, signal);
            }
        }
    }
}

enum Running {
    Piped(Guarded),
    #[cfg(unix)]
    Terminal(Session),
}

enum Input {
    Pipe(Option<ChildStdin>),
    #[cfg(unix)]
    Terminal(autopilot_platform::pty::Pty),
}

impl Input {
    /// Passes on what the run's side sends, for as long as it is there.
    async fn follow(mut self, mut from: impl AsyncRead + Unpin) {
        while let Ok(frame) = receive(&mut from).await {
            match (&mut self, frame) {
                (Input::Pipe(pipe), Frame::Data(bytes)) => {
                    let taken = match pipe {
                        Some(open) => open.write_all(&bytes).await.is_ok() && open.flush().await.is_ok(),
                        None => true,
                    };
                    if !taken {
                        *pipe = None;
                    }
                }
                (Input::Pipe(pipe), Frame::Finished) => *pipe = None,
                #[cfg(unix)]
                (Input::Terminal(terminal), Frame::Data(bytes)) => drop(terminal.write_all(&bytes).await),
                #[cfg(unix)]
                (Input::Terminal(terminal), Frame::Size(size)) => terminal.resize(size.cols, size.rows),
                _ => {}
            }
        }
    }
}

async fn pump(mut from: impl AsyncRead + Unpin, frames: mpsc::Sender<Frame>, frame: fn(Bytes) -> Frame) {
    let mut chunk = vec![0; CHUNK];
    while let Ok(read @ 1..) = from.read(&mut chunk).await {
        if frames.send(frame(Bytes::copy_from_slice(&chunk[..read]))).await.is_err() {
            return;
        }
    }
}

fn code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}

impl Running {
    fn start(command: &mut Command, terminal: Option<TerminalSize>) -> std::io::Result<Running> {
        #[cfg(unix)]
        if let Some(size) = terminal {
            let (child, terminal) = autopilot_platform::pty::Pty::spawn(command.kill_on_drop(true), size.cols, size.rows)?;
            return Ok(Running::Terminal(Session { child, terminal }));
        }
        #[cfg(not(unix))]
        let _ = terminal;
        Guarded::spawn(command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())).map(Running::Piped)
    }

    fn child(&mut self) -> &mut Child {
        match self {
            Running::Piped(guarded) => &mut guarded.child,
            #[cfg(unix)]
            Running::Terminal(session) => &mut session.child,
        }
    }

    /// Ends what the command left running. A terminal hangs up on it by itself.
    fn end_rest(&mut self) {
        match self {
            Running::Piped(guarded) => guarded.end(),
            #[cfg(unix)]
            Running::Terminal(_) => {}
        }
    }

    fn plumb(&mut self, frames: mpsc::Sender<Frame>) -> Input {
        match self {
            Running::Piped(Guarded { child, .. }) => {
                if let Some(errors) = child.stderr.take() {
                    tokio::spawn(pump(errors, frames.clone(), Frame::Errors));
                }
                if let Some(output) = child.stdout.take() {
                    tokio::spawn(pump(output, frames, Frame::Data));
                }
                Input::Pipe(child.stdin.take())
            }
            #[cfg(unix)]
            Running::Terminal(session) => {
                let terminal = session.terminal.clone();
                tokio::spawn(async move {
                    let mut chunk = vec![0; CHUNK];
                    while let Ok(read @ 1..) = terminal.read(&mut chunk).await {
                        if frames.send(Frame::Data(Bytes::copy_from_slice(&chunk[..read]))).await.is_err() {
                            return;
                        }
                    }
                });
                Input::Terminal(session.terminal.clone())
            }
        }
    }

    /// Runs until the command ends or nobody waits for it any more. Dropping it ends the command.
    async fn follow(mut self, stream: Stream) -> std::io::Result<()> {
        let (from, mut to) = tokio::io::split(stream);
        let (frames, mut output) = mpsc::channel(8);
        let input = self.plumb(frames).follow(from);
        let running = async {
            let mut open = true;
            let status = loop {
                tokio::select! {
                    frame = output.recv(), if open => match frame {
                        Some(frame) => send(&mut to, &frame).await?,
                        None => open = false,
                    },
                    status = self.child().wait() => break status?,
                }
            };
            self.end_rest();
            while let Ok(Some(frame)) = tokio::time::timeout(LAST_OUTPUT, output.recv()).await {
                send(&mut to, &frame).await?;
            }
            send(&mut to, &Frame::Exit(code(status))).await?;
            to.shutdown().await
        };
        tokio::select! {
            () = input => Ok(()),
            ended = running => ended,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use autopilot_reach::near::{ask, exec, get, put, Exec};
    use autopilot_reach::wire::pair;

    struct Bench {
        _dir: tempfile::TempDir,
        shared: Arc<Shared>,
    }

    impl Bench {
        fn new() -> Bench {
            let dir = tempfile::tempdir().unwrap();
            let shared = Arc::new(Shared::for_test(dir.path().join("data")).0);
            Bench { _dir: dir, shared }
        }

        fn link(&self, id: &str, lease_id: &str, phones_only: bool) -> (Mux, mpsc::UnboundedReceiver<Stream>) {
            let (near, far) = pair(End::default());
            let request = DeviceLink { request_id: "r".into(), link_id: id.into(), url: String::new(), token: String::new(), run_id: "run_1".into(), lease_id: lease_id.into(), phones_only };
            let (mux, streams) = Mux::new(far, false);
            serve(self.shared.clone(), &request, mux, streams);
            Mux::new(near, true)
        }
    }

    async fn run(link: &Mux, command: ReachCommand, terminal: Option<TerminalSize>, input: &'static [u8]) -> (Result<i32, String>, String, String) {
        let (mut out, mut errors, (_sizes, sizes)) = (Vec::new(), Vec::new(), mpsc::channel(1));
        let what = Exec { command, cwd: Some("/".into()), terminal };
        let code = exec(link, what, Some(input), sizes, &mut out, &mut errors).await;
        (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&errors).into_owned())
    }

    fn line(text: &str) -> ReachCommand {
        ReachCommand::Line(text.into())
    }

    fn runs(pid: i32) -> bool {
        // SAFETY: signal 0 only asks whether the process is there.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[tokio::test]
    async fn a_command_gets_its_input_and_gives_both_outputs_and_its_code() {
        let bench = Bench::new();
        let (link, _back) = bench.link("one", "lease_1", false);
        let (code, out, errors) = run(&link, line("pwd; tr a-z A-Z; echo oops >&2; exit 7"), None, b"hello").await;
        assert_eq!((code, out.as_str(), errors.as_str()), (Ok(7), "/\nHELLO", "oops\n"));
        let (code, out, _) = run(&link, ReachCommand::Program(vec!["echo".into(), "a b".into(), "$HOME".into()]), None, b"").await;
        assert_eq!((code, out.as_str()), (Ok(0), "a b $HOME\n"), "a program's arguments are not read by a shell");
        let (code, ..) = run(&link, line("kill -9 $$"), None, b"").await;
        assert_eq!(code, Ok(137));
        let (missing, ..) = run(&link, ReachCommand::Program(vec!["no-such-program".into(), "x".into()]), None, b"").await;
        assert!(missing.unwrap_err().contains("Could not start"));
    }

    #[tokio::test]
    async fn much_output_arrives_whole() {
        let bench = Bench::new();
        let (link, _back) = bench.link("one", "lease_1", false);
        let (code, out, _) = run(&link, line("head -c 3000000 /dev/zero | tr '\\0' x"), None, b"").await;
        assert_eq!((code, out.len()), (Ok(0), 3_000_000));
    }

    #[tokio::test]
    async fn a_shell_in_a_terminal_knows_its_size() {
        let bench = Bench::new();
        let (link, _back) = bench.link("one", "lease_1", false);
        let (code, out, _) = run(&link, line("tty >/dev/null && stty size; exit 4"), Some(TerminalSize { cols: 91, rows: 17 }), b"").await;
        assert_eq!((code, out.trim()), (Ok(4), "17 91"));
    }

    /// Starts something that would go on for a minute, and gives its process.
    async fn long(link: &Mux, terminal: Option<TerminalSize>) -> (Stream, i32) {
        let command = line("sleep 60 & echo $!; wait");
        let (mut stream, _) = ask(link, &ReachAsk::Exec { command, cwd: None, terminal }).await.unwrap();
        let Frame::Data(said) = receive(&mut stream).await.unwrap() else { panic!("its number") };
        (stream, String::from_utf8_lossy(&said).trim().parse().unwrap())
    }

    async fn ended(pid: i32) {
        for _ in 0..200 {
            if !runs(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{pid} still runs");
    }

    #[tokio::test]
    async fn what_a_link_started_ends_with_the_command_line_that_asked_and_with_the_link() {
        let bench = Bench::new();
        let (link, _back) = bench.link("one", "lease_1", false);
        let (stream, first) = long(&link, None).await;
        let (_kept, second) = long(&link, None).await;
        let (_also, third) = long(&link, Some(TerminalSize { cols: 80, rows: 24 })).await;
        drop(stream);
        ended(first).await;
        assert!(runs(second) && runs(third));
        link.end.over("the run's turn ended");
        ended(second).await;
        ended(third).await;
    }

    #[tokio::test]
    async fn older_work_of_a_run_has_ended_before_its_newer_turn_starts() {
        let bench = Bench::new();
        let (old, _back) = bench.link("one", "lease_1", false);
        let (_stream, pid) = long(&old, None).await;
        assert!(bench.shared.links.end_older("run_1", "lease_1").await && !old.end.is_over(), "links of one lease live side by side");
        assert!(bench.shared.links.end_older("run_2", "lease_9").await && !old.end.is_over(), "another run's are left alone");
        assert!(bench.shared.links.end_older("run_1", "lease_2").await);
        assert_eq!(old.end.why(), "the run has a newer turn");
        ended(pid).await;
    }

    #[tokio::test]
    async fn files_go_both_ways_and_a_missing_one_is_named() {
        let bench = Bench::new();
        let (link, _back) = bench.link("one", "lease_1", false);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let there = dir.path().join("there");
        let placed = put(&link, &dir.path().join("a.txt"), &format!("{}/", there.display())).await.unwrap();
        assert_eq!(placed, there.join("a.txt").display().to_string());
        let back = get(&link, &placed, &dir.path().join("b.txt")).await.unwrap();
        assert_eq!(std::fs::read_to_string(back).unwrap(), "hello");
        assert!(get(&link, "/no/such/file", dir.path()).await.unwrap_err().contains("/no/such/file"));
        assert!(put(&link, &dir.path().join("a.txt"), "/dev/null/x").await.unwrap_err().contains("/dev/null/x"));
    }

    #[tokio::test]
    async fn a_port_there_is_reached_and_one_opened_there_leads_back() {
        let bench = Bench::new();
        let (link, mut back) = bench.link("one", "lease_1", false);
        let server = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = server.local_addr().unwrap().port();
        let (mut stream, _) = ask(&link, &ReachAsk::Port { port }).await.unwrap();
        let mut socket = server.accept().await.unwrap().0;
        stream.write_all(b"ping").await.unwrap();
        let mut said = [0; 4];
        socket.read_exact(&mut said).await.unwrap();
        assert_eq!(&said, b"ping");
        drop(server);
        // A process that another test is starting holds the socket for a moment.
        let refused = async {
            loop {
                match ask(&link, &ReachAsk::Port { port }).await {
                    Err(problem) => return problem,
                    Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        };
        assert!(tokio::time::timeout(Duration::from_secs(10), refused).await.unwrap().contains(&port.to_string()));

        let (listening, answer) = ask(&link, &ReachAsk::Listen { port: 0 }).await.unwrap();
        let mut caller = TcpStream::connect(("127.0.0.1", answer.port.unwrap())).await.unwrap();
        let mut stream = back.recv().await.unwrap();
        assert_eq!(Some(hear::<ReachBack>(&mut stream).await.unwrap().port), answer.port);
        stream.write_all(b"pong").await.unwrap();
        caller.read_exact(&mut said).await.unwrap();
        assert_eq!(&said, b"pong");
        drop(listening);
        for _ in 0..100 {
            if TcpStream::connect(("127.0.0.1", answer.port.unwrap())).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the port stayed open");
    }

    #[tokio::test]
    async fn a_link_for_phones_gives_nothing_else() {
        let bench = Bench::new();
        let (link, _back) = bench.link("one", "lease_1", true);
        assert!(run(&link, line("id"), None, b"").await.0.unwrap_err().contains("only for the phones"));
        assert!(ask(&link, &ReachAsk::Get { path: "/etc/hosts".into() }).await.is_err());
    }
}
