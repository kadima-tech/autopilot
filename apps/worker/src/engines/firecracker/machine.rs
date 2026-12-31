use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _, Result};
use autopilot_contracts::reach::{ReachCommand, TerminalSize};
use autopilot_reach::frames::{receive, Frame};
use autopilot_reach::near::{exec, Exec};
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::vsock::{connect, link, Door, SOCKET};
use super::{archive, network, own_program, programs, Store};
use crate::engines::containers::last_line;
use crate::engines::Power;

const DISK: &str = "disk.ext4";
const SIZE: &str = "size.json";
const SETTINGS: &str = "machine.json";
/// Held, with the keeper's process id in it, for as long as the keeper or Firecracker runs.
const LOCK: &str = "running";
const CONSOLE: &str = "console.log";
/// A guest can write to its console without end.
const CONSOLE_LIMIT: u64 = 256 << 10;

const BOOT: Duration = Duration::from_secs(60);
const SHUT_DOWN: Duration = Duration::from_secs(40);
/// Killed, it first gives back all the memory of the guest.
const GOES: Duration = Duration::from_secs(30);
const COPY: Duration = Duration::from_secs(600);
const AGAIN: Duration = Duration::from_millis(50);
/// The most Firecracker gives one machine.
const MOST_CPUS: i64 = 32;

pub const KEEP: &str = "microvm-keep";
pub const EXEC: &str = "microvm-exec";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Size {
    pub cpus: i64,
    pub memory_mb: i64,
}

/// A virtual machine: a folder with its disk, its size and the way in.
#[derive(Clone)]
pub struct Machine {
    store: Store,
    pub name: String,
    folder: PathBuf,
}

impl Store {
    pub fn machine(&self, name: &str) -> Machine {
        Machine { store: self.clone(), name: name.to_owned(), folder: self.machines().join(name) }
    }

    pub fn all(&self) -> std::io::Result<Vec<Machine>> {
        match std::fs::read_dir(self.machines()) {
            Ok(folders) => folders.map(|folder| Ok(self.machine(&folder?.file_name().to_string_lossy()))).collect(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }
}

impl Machine {
    pub fn disk(&self) -> PathBuf {
        self.folder.join(DISK)
    }

    /// Writes the machine down, with a copy of this disk or an empty one of its own.
    pub async fn make(&self, size: Size, disk: Option<&Path>) -> Result<()> {
        // Who can open its socket is root in it.
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.folder)?;
        std::fs::write(self.folder.join(SIZE), serde_json::to_vec(&size)?)?;
        let to = self.disk().display().to_string();
        let options = CommandOptions { timeout: Some(COPY), ..Default::default() };
        let out = match disk {
            Some(from) => command::output("cp", &["--reflink=auto", "--sparse=always", &from.display().to_string(), &to], options).await,
            None => {
                let mke2fs = super::mke2fs().map_err(anyhow::Error::msg)?.display().to_string();
                command::output(&mke2fs, &["-q", "-t", "ext4", "-m", "0", &to, super::image::DISK_SIZE], options).await
            }
        };
        if !out.ok() {
            bail!("could not make the disk of a virtual machine: {}", last_line(&out));
        }
        Ok(())
    }

    pub fn power(&self) -> Power {
        if self.keeper().is_some() { Power::Running } else { Power::Stopped }
    }

    /// The process that runs the machine; it leads a group with Firecracker in it.
    fn keeper(&self) -> Option<u32> {
        let mut lock = File::open(self.folder.join(LOCK)).ok()?;
        if !matches!(lock.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)) {
            return None;
        }
        let mut pid = String::new();
        lock.read_to_string(&mut pid).ok()?;
        // Zero while the process has only just taken the lock.
        Some(pid.trim().parse().unwrap_or(0))
    }

    /// Starts it, apart from this worker, and waits until commands run in it.
    pub async fn start(&self) -> Result<()> {
        if self.power() == Power::Stopped {
            self.launch().await?;
        }
        let deadline = Instant::now() + BOOT;
        while link(&self.folder, Door::Reach).await.is_err() {
            if self.power() == Power::Stopped {
                bail!("the virtual machine stopped while starting: {}", self.said());
            }
            if Instant::now() > deadline {
                let _ = self.kill_within(GOES).await;
                bail!("the virtual machine did not answer within {} seconds: {}", BOOT.as_secs(), self.said());
            }
            tokio::time::sleep(AGAIN).await;
        }
        Ok(())
    }

    async fn launch(&self) -> Result<()> {
        let programs = programs::ready(&self.store, None).await?;
        let size: Size = serde_json::from_slice(&std::fs::read(self.folder.join(SIZE))?).context("the size of the virtual machine")?;
        let cpus = std::thread::available_parallelism().map_or(1, |here| here.get() as i64).min(MOST_CPUS);
        let settings = json!({
            "boot-source": {
                "kernel_image_path": programs.kernel,
                "initrd_path": programs.start,
                "boot_args": format!("console=ttyS0 reboot=k panic=1 quiet random.trust_cpu=on rdinit=/init LD_LIBRARY_PATH={} -- {}", archive::LIBRARIES, super::guest::FIRST),
            },
            "drives": [{ "drive_id": "disk", "path_on_host": DISK, "is_root_device": false, "is_read_only": false, "cache_type": "Writeback" }],
            "machine-config": { "vcpu_count": size.cpus.clamp(1, cpus), "mem_size_mib": size.memory_mb },
            "vsock": { "guest_cid": 3, "uds_path": SOCKET },
            "entropy": {},
        });
        std::fs::write(self.folder.join(SETTINGS), serde_json::to_vec_pretty(&settings)?)?;
        self.keep_running(&programs.firecracker).await
    }

    async fn keep_running(&self, firecracker: &Path) -> Result<()> {
        let console = File::create(self.folder.join(CONSOLE))?;
        let mut keeper = std::process::Command::new(own_program());
        keeper.arg0("autopilot-worker").arg(KEEP).arg(&self.folder).arg(firecracker).env_clear();
        keeper.stdin(Stdio::null()).stdout(console.try_clone()?).stderr(console).current_dir(&self.folder).process_group(0);
        let mut keeper = keeper.spawn().map_err(|err| anyhow!("could not start a virtual machine: {err}"))?;
        // Until it holds the lock it does not count as running.
        while self.keeper().is_none() {
            if let Some(status) = keeper.try_wait()? {
                bail!("the virtual machine did not start ({status}): {}", self.said());
            }
            tokio::time::sleep(AGAIN).await;
        }
        std::thread::spawn(move || keeper.wait());
        Ok(())
    }

    /// What its console said last.
    pub fn said(&self) -> String {
        last_words(&String::from_utf8_lossy(&std::fs::read(self.folder.join(CONSOLE)).unwrap_or_default()))
    }

    /// Runs a command as root and gives what it said.
    pub async fn run(&self, words: &[&str], stdin: &[u8], limit: Duration) -> CommandOutput {
        let (mut out, mut errors) = (Vec::new(), Vec::new());
        let (_sizes, sizes) = mpsc::channel::<TerminalSize>(1);
        let command = Exec { command: ReachCommand::Program(words.iter().map(|word| (*word).to_owned()).collect()), cwd: Some("/".into()), terminal: None };
        let running = async {
            let (link, _streams) = link(&self.folder, Door::Reach).await.map_err(|err| err.to_string())?;
            exec(&link, command, Some(stdin), sizes, &mut out, &mut errors).await
        };
        let ended = tokio::time::timeout(limit, running).await;
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        match ended {
            Ok(Ok(code)) => CommandOutput { code, stdout: said(&out), stderr: said(&errors), ..Default::default() },
            Ok(Err(problem)) => CommandOutput { code: 1, stderr: problem, spawn_failed: true, ..Default::default() },
            Err(_) => CommandOutput { code: 1, stderr: format!("it took longer than {} seconds", limit.as_secs()), timed_out: true, ..Default::default() },
        }
    }

    /// Runs a command that must work, and says what it was for when it does not.
    pub async fn must(&self, what: &str, words: &[&str], stdin: &[u8], limit: Duration) -> Result<()> {
        let out = self.run(words, stdin, limit).await;
        if !out.ok() {
            bail!("could not {what} in the virtual machine: {}", last_line(&out));
        }
        Ok(())
    }

    /// Adds a layer of a container image to the disk: an unpacked tar archive.
    pub async fn layer(&self, from: impl std::io::Read + Send + 'static) -> Result<()> {
        let mut stream = connect(&self.folder, Door::Layer).await?;
        let mut from = from;
        let given = autopilot_reach::files::give(&mut stream, move |to| std::io::copy(&mut from, to).map(drop)).await;
        match receive(&mut stream).await {
            Ok(Frame::Finished) => Ok(given?),
            Ok(Frame::Problem(why)) => bail!(why),
            _ => bail!("the virtual machine stopped halfway: {}", self.said()),
        }
    }

    /// Shuts it down, so that its disk is whole.
    pub async fn stop(&self) -> Result<()> {
        if let Ok(mut stream) = connect(&self.folder, Door::Off).await {
            let _ = tokio::time::timeout(SHUT_DOWN, stream.read_u8()).await;
            if self.ends_within(Duration::from_secs(5)).await {
                return Ok(());
            }
        }
        self.kill_within(GOES).await
    }

    async fn ends_within(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while self.power() == Power::Running {
            if Instant::now() > deadline {
                return false;
            }
            tokio::time::sleep(AGAIN).await;
        }
        true
    }

    /// Ends it at once, and waits until none of its processes is left.
    async fn kill_within(&self, limit: Duration) -> Result<()> {
        let deadline = Instant::now() + limit;
        let mut group = None;
        loop {
            let keeper = self.keeper();
            group = keeper.filter(|keeper| *keeper > 1).or(group);
            if keeper.is_none() && group.is_none_or(|group| running_in(group).is_empty()) {
                return Ok(());
            }
            if Instant::now() > deadline {
                bail!("the virtual machine {} does not stop: it still runs {limit:?} after it was killed (process group {})", self.name, group.unwrap_or(0));
            }
            if let Some(group) = group.filter(|_| keeper.is_some()) {
                autopilot_platform::groups::signal_group(group, libc::SIGKILL);
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    pub async fn destroy(&self) -> Result<()> {
        self.kill_within(GOES).await?;
        match std::fs::remove_dir_all(&self.folder) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        }
    }

    /// The program and arguments that run a command in it, over their own input and output.
    pub fn reach(&self, words: &[&str]) -> (PathBuf, Vec<String>) {
        let args = [EXEC, &self.folder.display().to_string()].into_iter().chain(words.iter().copied()).map(str::to_owned).collect();
        (own_program(), args)
    }
}

/// The processes of a group that have not ended, also when nobody has collected those that have.
fn running_in(group: u32) -> Vec<i32> {
    let of_group = |entry: std::fs::DirEntry| {
        let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
        // Its name is in parentheses and may hold anything; its state, parent and group come next.
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        let (state, of) = (fields.next()?, fields.nth(1)?);
        (of.parse() == Ok(group) && !matches!(state, "Z" | "X")).then(|| entry.file_name().to_string_lossy().parse().ok())?
    };
    std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(of_group).collect()
}

/// What a console says last, without Firecracker's own log. A kernel that panics says why before a long trace.
fn last_words(console: &str) -> String {
    let lines: Vec<&str> = console.lines().map(str::trim).filter(|line| !line.is_empty() && !line.contains("[anonymous-instance:")).collect();
    let end = lines.iter().position(|line| line.contains("Kernel panic")).map_or(lines.len(), |at| at + 1);
    if end == 0 { "it said nothing".into() } else { lines[end.saturating_sub(3)..end].join(" / ") }
}

/// Runs a machine until it stops, and makes its connections. It outlives the worker that started it.
pub async fn keep(folder: &Path, firecracker: &Path) -> i32 {
    match kept(folder, firecracker).await {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err:#}");
            1
        }
    }
}

async fn kept(folder: &Path, firecracker: &Path) -> Result<()> {
    let mut lock = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(folder.join(LOCK))?;
    let deadline = Instant::now() + Duration::from_secs(1);
    // Who only looks whether it runs holds the lock for a moment too.
    while lock.try_lock().is_err() {
        if Instant::now() > deadline {
            bail!("this virtual machine runs already");
        }
        tokio::time::sleep(AGAIN).await;
    }
    lock.set_len(0)?;
    write!(lock, "{}", std::process::id())?;
    let _ = std::fs::remove_file(folder.join(SOCKET));
    let mut command = tokio::process::Command::new(firecracker);
    command.args(["--no-api", "--config-file", SETTINGS]).current_dir(folder).stdin(Stdio::null()).stdout(Stdio::piped()).kill_on_drop(true);
    // Firecracker keeps the lock open too, so that it is held until both have ended.
    let held = lock.as_raw_fd();
    // SAFETY: prctl and fcntl are async-signal-safe. The thread that starts it is the main one, so the signal comes when this process ends.
    unsafe {
        command.pre_exec(move || match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) | libc::fcntl(held, libc::F_SETFD, 0) {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        });
    }
    let mut machine = command.spawn().context("could not start Firecracker")?;
    let console = machine.stdout.take().context("its console")?;
    let status = tokio::select! {
        status = machine.wait() => status?,
        () = network::serve(folder) => unreachable!("it goes on for ever"),
        err = write_down(console) => return Err(err.context("could not keep what the console says")),
    };
    if status.success() { Ok(()) } else { Err(anyhow!("Firecracker ended with {status}")) }
}

/// Keeps the last of what the console said in this process's own output.
async fn write_down(mut console: impl tokio::io::AsyncRead + Unpin) -> anyhow::Error {
    let (mut chunk, mut kept) = (vec![0; 4096], 0);
    let mut out = std::io::stdout();
    loop {
        match console.read(&mut chunk).await {
            Ok(0) => std::future::pending().await,
            Ok(read) => {
                kept += read as u64;
                if kept > CONSOLE_LIMIT {
                    kept = read as u64;
                    // SAFETY: descriptor 1 is this process's own output, a file.
                    let mut file = std::mem::ManuallyDrop::new(unsafe { <File as std::os::fd::FromRawFd>::from_raw_fd(1) });
                    if let Err(err) = file.set_len(0).and_then(|()| file.rewind()) {
                        return err.into();
                    }
                }
                if let Err(err) = out.write_all(&chunk[..read]).and_then(|()| out.flush()) {
                    return err.into();
                }
            }
            Err(err) => return err.into(),
        }
    }
}

/// Joins this process's input and output to a command in the machine.
pub async fn exec_in(folder: &Path, words: Vec<String>) -> i32 {
    let (_sizes, sizes) = mpsc::channel(1);
    let command = Exec { command: ReachCommand::Program(words), cwd: Some("/".into()), terminal: None };
    let running = async {
        let (link, _streams) = link(folder, Door::Reach).await.map_err(|err| err.to_string())?;
        exec(&link, command, Some(tokio::io::stdin()), sizes, &mut tokio::io::stdout(), &mut tokio::io::stderr()).await
    };
    running.await.unwrap_or_else(|problem| {
        eprintln!("{problem}");
        1
    })
}

#[cfg(test)]
mod tests {
    use super::super::registry::Image;
    use super::*;
    use autopilot_reach::near::{ask, get, put};
    use autopilot_contracts::reach::ReachAsk;
    use tokio::io::AsyncWriteExt as _;

    const QUICK: Duration = Duration::from_secs(60);

    /// Leaves nothing running when a test fails.
    struct Gone(Machine);

    impl Drop for Gone {
        fn drop(&mut self) {
            if let Some(keeper) = self.0.keeper().filter(|keeper| *keeper > 1) {
                autopilot_platform::groups::signal_group(keeper, libc::SIGKILL);
            }
            let _ = std::fs::remove_dir_all(&self.0.folder);
        }
    }

    /// A machine whose Firecracker is a stand-in, and which cannot finish ending until told or this is dropped.
    async fn slow_to_end(store: &Store, name: &str) -> (Gone, u32, std::sync::mpsc::Sender<()>) {
        let machine = Gone(store.machine(&format!("{name}-{}", std::process::id())));
        std::fs::create_dir_all(&machine.0.folder).unwrap();
        let firecracker = machine.0.folder.join("firecracker");
        autopilot_worker_kit::testing::script(&firecracker, "#!/bin/sh\n[ $# = 0 ] || exec sleep 600\n");
        machine.0.keep_running(&firecracker).await.unwrap();
        let keeper = loop {
            match machine.0.keeper() {
                Some(keeper) if running_in(keeper).len() == 2 => break keeper,
                _ => tokio::time::sleep(AGAIN).await,
            }
        };
        let child = running_in(keeper).into_iter().find(|process| *process != keeper as i32).unwrap();
        let ((go, told), (ready, held)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            // SAFETY: it takes numbers only. The traced process waits at its end until this thread, which traces it, is over.
            let traced = unsafe { libc::ptrace(libc::PTRACE_SEIZE, child, 0 as libc::c_long, libc::PTRACE_O_TRACEEXIT as libc::c_long) };
            ready.send(if traced == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }).unwrap();
            let _ = told.recv();
        });
        held.recv().unwrap().unwrap();
        (machine, keeper, go)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_machine_is_gone_only_when_firecracker_is() {
        let Some(store) = super::super::tested() else { return };
        let (machine, keeper, go) = slow_to_end(&store, "slow").await;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            go.send(()).unwrap();
        });
        machine.0.destroy().await.unwrap();
        assert!(running_in(keeper).is_empty(), "nothing of it runs on");
        assert!(!machine.0.folder.exists(), "its folder goes");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_machine_that_does_not_end_is_an_error_and_still_counts_as_running() {
        let Some(store) = super::super::tested() else { return };
        let (machine, keeper, go) = slow_to_end(&store, "stuck").await;
        let problem = machine.0.kill_within(Duration::from_millis(300)).await.unwrap_err().to_string();
        assert!(problem.contains("does not stop") && problem.contains(&keeper.to_string()), "{problem}");
        assert_eq!(machine.0.power(), Power::Running);
        go.send(()).unwrap();
        machine.0.destroy().await.unwrap();
        assert!(running_in(keeper).is_empty());
    }

    async fn said(machine: &Machine, script: &str) -> String {
        let out = machine.run(&["bash", "-c", script], b"", QUICK).await;
        assert!(out.ok(), "{script}: {} {}", out.stdout, out.stderr);
        out.stdout.trim().to_owned()
    }

    #[test]
    fn a_machine_that_stops_says_why() {
        let log = "2026-12-30T21:07:10 [anonymous-instance:main] Running Firecracker\n[0.1] Failed to execute /init (error -2)\n[0.2] Kernel panic - not syncing: No working init found.\n[0.3] Call Trace:\n[0.4] Rebooting\n";
        assert_eq!(last_words(log), "[0.1] Failed to execute /init (error -2) / [0.2] Kernel panic - not syncing: No working init found.");
        assert_eq!((last_words("a\nb\nc\nd\n").as_str(), last_words("").as_str()), ("b / c / d", "it said nothing"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_machine_runs_commands_moves_files_reaches_the_network_and_goes_away() {
        let Some(store) = super::super::tested() else { return };
        let machine = store.machine(&format!("test-{}", std::process::id()));
        let _gone = Gone(machine.clone());
        machine.make(Size { cpus: 2, memory_mb: 2048 }, None).await.unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&machine.folder).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o700, "nobody else may enter it");
        machine.start().await.unwrap();
        let folder = tempfile::tempdir().unwrap();
        let mut image = Image::find("debian:trixie-slim").await.unwrap();
        for number in 0..image.layers() {
            machine.layer(image.layer(number, &folder.path().join("layer")).await.unwrap()).await.unwrap();
        }
        machine.stop().await.unwrap();
        assert_eq!(machine.power(), Power::Stopped);
        let began = Instant::now();
        machine.start().await.unwrap();
        eprintln!("started in {:?}", began.elapsed());

        assert_eq!(said(&machine, "id -u; hostname; nproc; . /etc/os-release; echo $VERSION_CODENAME").await, "0\nautopilot-device\n2\ntrixie");
        let out = machine.run(&["sh", "-c", "cat; echo no >&2; exit 7"], b"given", QUICK).await;
        assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (7, "given", "no\n"));

        let (reach, _streams) = link(&machine.folder, Door::Reach).await.unwrap();
        let (_sizes, sizes) = mpsc::channel(1);
        let shell = Exec { command: ReachCommand::Program(["bash", "-c", "tty; stty size; cat <(echo named)"].map(str::to_owned).to_vec()), cwd: None, terminal: Some(TerminalSize { cols: 97, rows: 31 }) };
        let mut screen = Vec::new();
        let code = exec(&reach, shell, None::<&[u8]>, sizes, &mut screen, &mut Vec::new()).await.unwrap();
        assert_eq!((code, String::from_utf8_lossy(&screen).replace('\r', "").as_str()), (0, "/dev/pts/0\n31 97\nnamed\n"));

        let (from, back) = (folder.path().join("big"), folder.path().join("back"));
        let data: Vec<u8> = (0..20_000_000u32).map(|n| (n % 251) as u8).collect();
        std::fs::write(&from, &data).unwrap();
        assert_eq!(put(&reach, &from, "/srv/").await.unwrap(), "/srv/big");
        get(&reach, "/srv/big", &back).await.unwrap();
        assert!(std::fs::read(&back).unwrap() == data);

        said(&machine, "apt-get update -qq && apt-get install -y -qq --no-install-recommends busybox ca-certificates curl >/dev/null 2>&1; curl -fsS -o /dev/null -w '%{http_code}' https://github.com").await;
        let host = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = host.local_addr().unwrap().port();
        for refused in ["127.0.0.1", "169.254.169.254", "10.0.2.2"] {
            let out = machine.run(&["curl", "-sS", "-m", "5", &format!("http://{refused}:{port}")], b"", QUICK).await;
            assert!(!out.ok(), "{refused} answers: {}", out.stdout);
        }
        assert!(tokio::time::timeout(Duration::from_millis(200), host.accept()).await.is_err(), "nothing of the host is reached");

        // It goes into the background before it listens.
        said(&machine, "busybox httpd -p 8080 -h /srv; curl -fsS --retry 30 --retry-delay 1 --retry-connrefused -o /dev/null http://127.0.0.1:8080/big").await;
        let (mut stream, _) = ask(&reach, &ReachAsk::Port { port: 8080 }).await.unwrap();
        stream.write_all(b"GET /big HTTP/1.0\r\n\r\n").await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        assert!(answer.ends_with(&data), "{} bytes", answer.len());

        machine.stop().await.unwrap();
        machine.start().await.unwrap();
        assert_eq!(said(&machine, "stat -c %s /srv/big").await, data.len().to_string(), "the disk stays");
        let keeper = machine.keeper().unwrap();
        machine.destroy().await.unwrap();
        assert!(!machine.folder.exists(), "its folder goes");
        assert!(running_in(keeper).is_empty(), "nothing of it runs on");
    }
}
