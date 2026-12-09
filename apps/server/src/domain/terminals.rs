//! Port of `apps/api/src/domain/terminals.ts`: live shells in a workstream's
//! `home` checkout or a repository's main-branch checkout.
//!
//! A terminal is a login shell behind a pseudo-terminal this process owns;
//! there is no persistence layer, the process is the session. A reconnect
//! replays the recent output; a server restart ends the shell. The shell runs
//! in its own session, so closing the terminal (or this process dying, which
//! closes the pty) hangs it up and leaves no orphan.
//!
//! Preparing the checkout writes the mirror, which stays with the TypeScript
//! `RepoManager` (`routes/terminals.rs` asks it for the directory first).

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use autopilot_contracts::js;
use autopilot_contracts::views::{TerminalStatus, TerminalView};
use serde::Serialize;
use tokio::io::unix::AsyncFd;
use tokio::sync::{mpsc, Notify};

use crate::domain::ids::random_uuid;

/// Recent output kept for reconnects, in UTF-16 units.
pub const MAX_BUFFER_CHARS: usize = 200_000;
const DEFAULT_COLS: i64 = 100;
const DEFAULT_ROWS: i64 = 30;

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TerminalMessage {
    Output { data: String },
    Exit { code: Option<i64> },
}

#[derive(Default)]
pub struct CreateTerminalOptions {
    pub name: Option<String>,
    pub cols: Option<f64>,
    pub rows: Option<f64>,
}

/// Where a shell works: a workstream's `home` checkout or a repository's main-branch checkout.
pub enum TerminalScope {
    Workstream(String),
    Repository(String),
}

type Pty = Arc<AsyncFd<OwnedFd>>;

struct State {
    status: TerminalStatus,
    exit_code: Option<i64>,
    cols: i64,
    rows: i64,
    buffer: String,
    buffer_units: usize,
    updated_at: String,
    listeners: Vec<mpsc::UnboundedSender<TerminalMessage>>,
    pid: Option<i32>,
    pty: Option<Pty>,
    input: Option<mpsc::UnboundedSender<Vec<u8>>>,
}

struct Terminal {
    id: String,
    order: u64,
    workstream_id: String,
    repository_id: Option<String>,
    name: String,
    cwd: String,
    shell: String,
    created_at: String,
    stop: Notify,
    state: Mutex<State>,
}

impl Terminal {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn view(&self, state: &State) -> TerminalView {
        TerminalView {
            id: self.id.clone(),
            workstream_id: self.workstream_id.clone(),
            repository_id: self.repository_id.clone(),
            name: self.name.clone(),
            cwd: self.cwd.clone(),
            shell: self.shell.clone(),
            status: state.status,
            exit_code: state.exit_code,
            cols: state.cols,
            rows: state.rows,
            created_at: self.created_at.clone(),
            updated_at: state.updated_at.clone(),
        }
    }

    fn emit(state: &mut State, message: TerminalMessage) {
        state.listeners.retain(|listener| listener.send(message.clone()).is_ok());
    }

    fn receive(&self, data: &str) {
        if data.is_empty() {
            return;
        }
        let mut guard = self.state();
        let state = &mut *guard;
        state.buffer.push_str(data);
        state.buffer_units += js::length(data);
        trim_front(&mut state.buffer, &mut state.buffer_units, MAX_BUFFER_CHARS);
        state.updated_at = js::now_iso();
        Self::emit(state, TerminalMessage::Output { data: data.to_string() });
    }

    fn finish(&self, code: Option<i64>) {
        let mut state = self.state();
        state.pty = None;
        state.input = None;
        if state.status == TerminalStatus::Exited && state.exit_code == code {
            return;
        }
        state.status = TerminalStatus::Exited;
        state.exit_code = code;
        state.updated_at = js::now_iso();
        Self::emit(&mut state, TerminalMessage::Exit { code });
    }
}

/// `buffer.slice(-max)` in UTF-16 units; a cut through a surrogate pair keeps U+FFFD in its place.
fn trim_front(buffer: &mut String, units: &mut usize, max: usize) {
    if *units <= max {
        return;
    }
    let mut excess = *units - max;
    let mut cut = 0;
    let mut split_pair = false;
    for ch in buffer.chars() {
        if excess == 0 {
            break;
        }
        let width = ch.len_utf16();
        if width > excess {
            split_pair = true;
            cut += ch.len_utf8();
            break;
        }
        excess -= width;
        cut += ch.len_utf8();
    }
    buffer.drain(..cut);
    if split_pair {
        buffer.insert(0, '\u{FFFD}');
    }
    *units = max;
}

/// `StringDecoder("utf8")`: a character split across reads is held until it completes.
#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn write(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        let mut rest: &[u8] = &self.pending;
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    rest = &[];
                    break;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    out.push_str(std::str::from_utf8(&rest[..valid]).unwrap_or_default());
                    match err.error_len() {
                        Some(len) => {
                            out.push('\u{FFFD}');
                            rest = &rest[valid + len..];
                        }
                        None => {
                            rest = &rest[valid..];
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        out
    }

    fn end(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        self.pending.clear();
        "\u{FFFD}".to_string()
    }
}

fn dimension(value: f64, fallback: i64, min: i64, max: i64) -> i64 {
    if !value.is_finite() {
        return fallback;
    }
    (value.trunc() as i64).clamp(min, max)
}

fn default_shell() -> String {
    let configured = std::env::var("SHELL").unwrap_or_default();
    let configured = js::trim(&configured);
    if !configured.is_empty() {
        return configured.to_string();
    }
    if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" }.to_string()
}

fn set_cloexec(fd: i32) {
    // SAFETY: fcntl on a descriptor this process just opened.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
}

fn window(cols: i64, rows: i64) -> libc::winsize {
    libc::winsize { ws_row: rows as u16, ws_col: cols as u16, ws_xpixel: 0, ws_ypixel: 0 }
}

/// A pseudo-terminal pair at the given size: the controller and the shell's end.
fn open_pty(cols: i64, rows: i64) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut controller, mut device) = (-1, -1);
    let mut size = window(cols, rows);
    // The size is `*const` on glibc and `*mut` on macOS.
    let size = std::ptr::addr_of_mut!(size) as _;
    // SAFETY: openpty writes two descriptors; null name and termios are allowed.
    let result = unsafe { libc::openpty(&mut controller, &mut device, std::ptr::null_mut(), std::ptr::null_mut::<libc::termios>(), size) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    set_cloexec(controller);
    set_cloexec(device);
    // SAFETY: both descriptors were just opened and are owned here alone.
    Ok(unsafe { (OwnedFd::from_raw_fd(controller), OwnedFd::from_raw_fd(device)) })
}

/// The environment `spawnShell` gives the shell, over this process's own.
fn shell_env(cols: i64, rows: i64) -> Vec<(&'static str, String)> {
    let term = std::env::var("TERM").ok().filter(|term| !term.is_empty() && term != "dumb");
    vec![
        ("TERM", term.unwrap_or_else(|| "xterm-256color".into())),
        ("COLORTERM", "truecolor".into()),
        ("LANG", std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into())),
        ("COLUMNS", cols.to_string()),
        ("LINES", rows.to_string()),
    ]
}

/// `<shell> -l` in its own session with the pty as its controlling terminal.
fn spawn_shell(shell: &str, cwd: &str, cols: i64, rows: i64) -> io::Result<(tokio::process::Child, OwnedFd)> {
    let (controller, device) = open_pty(cols, rows)?;
    let mut command = tokio::process::Command::new(shell);
    command
        .arg("-l")
        .current_dir(cwd)
        .envs(shell_env(cols, rows))
        .stdin(Stdio::from(device.try_clone()?))
        .stdout(Stdio::from(device.try_clone()?))
        .stderr(Stdio::from(device));
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    // SAFETY: the controller is ours; non-blocking for the reactor.
    unsafe {
        let flags = libc::fcntl(controller.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(controller.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    Ok((child, controller))
}

/// How the pty helper exited: the shell's status, or 256 less the signal that ended it.
fn exit_code(status: std::process::ExitStatus) -> Option<i64> {
    status.code().map(i64::from).or_else(|| status.signal().map(|signal| i64::from((256 - signal) & 0xff)))
}

async fn read_output(terminal: Arc<Terminal>, pty: Pty, mut child: tokio::process::Child) {
    let mut decoder = Utf8Decoder::default();
    let mut chunk = vec![0u8; 65536];
    let stopped = loop {
        let mut guard = tokio::select! {
            guard = pty.readable() => match guard { Ok(guard) => guard, Err(_) => break false },
            () = terminal.stop.notified() => break true,
        };
        // SAFETY: reading into a buffer this function owns.
        let read = guard.try_io(|fd| match unsafe { libc::read(fd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) } {
            n if n >= 0 => Ok(n as usize),
            _ => Err(io::Error::last_os_error()),
        });
        match read {
            Err(_would_block) => continue,
            Ok(Ok(0)) => break false,
            Ok(Ok(n)) => terminal.receive(&decoder.write(&chunk[..n])),
            Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
            // EIO: every holder of the shell's end has closed it.
            Ok(Err(_)) => break false,
        }
    };
    drop(pty);
    let status = child.wait().await;
    if !stopped {
        terminal.receive(&decoder.end());
        terminal.finish(status.ok().and_then(exit_code));
    }
}

async fn write_input(pty: Pty, mut input: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(bytes) = input.recv().await {
        let mut written = 0;
        while written < bytes.len() {
            let Ok(mut guard) = pty.writable().await else { return };
            // SAFETY: writing from a buffer this function owns.
            let result = guard.try_io(|fd| match unsafe {
                libc::write(fd.as_raw_fd(), bytes[written..].as_ptr().cast(), bytes.len() - written)
            } {
                n if n >= 0 => Ok(n as usize),
                _ => Err(io::Error::last_os_error()),
            });
            match result {
                Err(_would_block) => continue,
                Ok(Ok(n)) => written += n,
                Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
                // The shell can close its end before the process exits.
                Ok(Err(_)) => return,
            }
        }
    }
}

#[derive(Default)]
pub struct TerminalManager {
    terminals: Mutex<HashMap<String, Arc<Terminal>>>,
    sequence: AtomicU64,
}

pub struct Subscription {
    pub terminal: TerminalView,
    pub data: String,
    pub messages: mpsc::UnboundedReceiver<TerminalMessage>,
}

impl TerminalManager {
    fn map(&self) -> MutexGuard<'_, HashMap<String, Arc<Terminal>>> {
        self.terminals.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn get(&self, id: &str) -> Option<Arc<Terminal>> {
        self.map().get(id).cloned()
    }

    fn sorted(map: &HashMap<String, Arc<Terminal>>, keep: impl Fn(&Terminal) -> bool) -> Vec<Arc<Terminal>> {
        let mut terminals: Vec<Arc<Terminal>> = map.values().filter(|terminal| keep(terminal)).cloned().collect();
        terminals.sort_by_key(|terminal| terminal.order);
        terminals
    }

    fn views(terminals: Vec<Arc<Terminal>>) -> Vec<TerminalView> {
        terminals.iter().map(|terminal| terminal.view(&terminal.state())).collect()
    }

    pub fn list(&self, workstream_id: &str) -> Vec<TerminalView> {
        Self::views(Self::sorted(&self.map(), |terminal| terminal.workstream_id == workstream_id))
    }

    pub fn list_for_repository(&self, repository_id: &str) -> Vec<TerminalView> {
        Self::views(Self::sorted(&self.map(), |terminal| terminal.repository_id.as_deref() == Some(repository_id)))
    }

    /// Open a shell in `cwd`, which must be a directory on this machine.
    pub async fn open(&self, scope: TerminalScope, cwd: &str, options: CreateTerminalOptions) -> Result<TerminalView, String> {
        let (workstream_id, repository_id) = match scope {
            TerminalScope::Workstream(id) => (id, None),
            TerminalScope::Repository(id) => (String::new(), Some(id)),
        };
        let is_directory = tokio::fs::metadata(Path::new(cwd)).await.is_ok_and(|info| info.is_dir());
        if !is_directory {
            return Err(if repository_id.is_some() {
                "This repository has no main-branch checkout on this machine.".into()
            } else {
                "This workstream has no checkout on this machine yet, so a terminal has nowhere to open. Start a run or create a task first.".into()
            });
        }
        let cols = dimension(options.cols.unwrap_or(f64::NAN), DEFAULT_COLS, 20, 400);
        let rows = dimension(options.rows.unwrap_or(f64::NAN), DEFAULT_ROWS, 6, 200);
        let shell = default_shell();
        let now = js::now_iso();
        let terminal = {
            let mut map = self.map();
            let siblings = match &repository_id {
                Some(id) => Self::sorted(&map, |terminal| terminal.repository_id.as_deref() == Some(id.as_str())),
                None => Self::sorted(&map, |terminal| terminal.workstream_id == workstream_id),
            };
            let used: std::collections::HashSet<&str> = siblings.iter().map(|terminal| terminal.name.as_str()).collect();
            let mut index = used.len() + 1;
            while used.contains(format!("Terminal {index}").as_str()) {
                index += 1;
            }
            let given = options.name.as_deref().map(js::trim).unwrap_or_default();
            let fallback = format!("Terminal {index}");
            let name = js::truncate(if given.is_empty() { &fallback } else { given }, 80);
            let terminal = Arc::new(Terminal {
                id: format!("term_{}", &random_uuid().replace('-', "")[..16]),
                order: self.sequence.fetch_add(1, Ordering::SeqCst) + 1,
                workstream_id,
                repository_id,
                name,
                cwd: cwd.to_string(),
                shell: shell.clone(),
                created_at: now.clone(),
                stop: Notify::new(),
                state: Mutex::new(State {
                    status: TerminalStatus::Running,
                    exit_code: None,
                    cols,
                    rows,
                    buffer: String::new(),
                    buffer_units: 0,
                    updated_at: now,
                    listeners: Vec::new(),
                    pid: None,
                    pty: None,
                    input: None,
                }),
            });
            map.insert(terminal.id.clone(), terminal.clone());
            terminal
        };

        // SAFETY: the controller is an open descriptor the AsyncFd owns from here on.
        let spawned = spawn_shell(&shell, cwd, cols, rows)
            .and_then(|(child, controller)| Ok((child, Arc::new(unsafe { AsyncFd::register(controller) }.map_err(io::Error::from)?))));
        match spawned {
            Ok((child, pty)) => {
                let (input, inputs) = mpsc::unbounded_channel();
                {
                    let mut state = terminal.state();
                    state.pid = child.id().map(|pid| pid as i32);
                    state.pty = Some(pty.clone());
                    state.input = Some(input);
                }
                tokio::spawn(write_input(pty.clone(), inputs));
                tokio::spawn(read_output(terminal.clone(), pty, child));
            }
            Err(err) => {
                terminal.receive(&format!("\r\n[terminal error: {err}]\r\n"));
                terminal.finish(None);
            }
        }
        let view = terminal.view(&terminal.state());
        Ok(view)
    }

    /// Tell a running shell its viewport changed. False: gone or exited.
    pub fn resize(&self, id: &str, cols: f64, rows: f64) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        let mut state = terminal.state();
        if state.status != TerminalStatus::Running {
            return false;
        }
        state.cols = dimension(cols, state.cols, 20, 400);
        state.rows = dimension(rows, state.rows, 6, 200);
        let Some(pty) = &state.pty else { return false };
        let size = window(state.cols, state.rows);
        // SAFETY: TIOCSWINSZ on the controller this terminal owns; the shell gets SIGWINCH.
        unsafe { libc::ioctl(pty.get_ref().as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
        true
    }

    /// Write input to a running shell. False means the terminal is gone or exited.
    pub fn write(&self, id: &str, data: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        let state = terminal.state();
        if state.status != TerminalStatus::Running {
            return false;
        }
        state.input.as_ref().is_some_and(|input| input.send(data.as_bytes().to_vec()).is_ok())
    }

    /// The replay buffer and every later message, with nothing lost or repeated between them.
    pub fn subscribe(&self, id: &str) -> Option<Subscription> {
        let terminal = self.get(id)?;
        let mut state = terminal.state();
        let (listener, messages) = mpsc::unbounded_channel();
        state.listeners.push(listener);
        Some(Subscription { terminal: terminal.view(&state), data: state.buffer.clone(), messages })
    }

    /// Close the shell and end every output stream.
    pub fn close(&self, id: &str) -> bool {
        let Some(terminal) = self.map().remove(id) else { return false };
        let mut state = terminal.state();
        if let (Some(pid), TerminalStatus::Running) = (state.pid, &state.status) {
            // SAFETY: signals to the shell's own session, which this terminal started.
            unsafe {
                libc::killpg(pid, libc::SIGHUP);
                libc::kill(pid, libc::SIGKILL);
            }
        }
        terminal.stop.notify_one();
        state.pty = None;
        state.input = None;
        state.status = TerminalStatus::Exited;
        state.updated_at = js::now_iso();
        Terminal::emit(&mut state, TerminalMessage::Exit { code: None });
        state.listeners.clear();
        true
    }

    pub fn close_all(&self) {
        let ids: Vec<String> = self.map().keys().cloned().collect();
        for id in ids {
            self.close(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buffer_keeps_the_last_units_as_slice_does() {
        let mut buffer = "abcdef".to_string();
        let mut units = 6;
        trim_front(&mut buffer, &mut units, 4);
        assert_eq!((buffer.as_str(), units), ("cdef", 4));
        let mut buffer = "a😀b".to_string();
        let mut units = js::length(&buffer);
        trim_front(&mut buffer, &mut units, 2);
        assert_eq!((buffer.as_str(), units), ("\u{FFFD}b", 2));
    }

    #[test]
    fn a_character_split_across_reads_is_decoded_whole() {
        let mut decoder = Utf8Decoder::default();
        let bytes = "é😀".as_bytes();
        assert_eq!(decoder.write(&bytes[..1]), "");
        assert_eq!(decoder.write(&bytes[1..3]), "é");
        assert_eq!(decoder.write(&bytes[3..]), "😀");
        assert_eq!(decoder.write(&[b'a', 0xff, b'b']), "a\u{FFFD}b");
        assert_eq!(decoder.write(&[0xe2, 0x82]), "");
        assert_eq!(decoder.end(), "\u{FFFD}");
    }

    #[test]
    fn dimensions_are_truncated_and_clamped() {
        assert_eq!(dimension(100.9, 1, 20, 400), 100);
        assert_eq!(dimension(5.0, 1, 20, 400), 20);
        assert_eq!(dimension(1e9, 1, 20, 400), 400);
        assert_eq!(dimension(f64::NAN, 77, 20, 400), 77);
    }

    #[test]
    fn a_signal_reads_as_the_pty_helper_exited() {
        assert_eq!(exit_code(std::process::ExitStatus::from_raw(3 << 8)), Some(3));
        assert_eq!(exit_code(std::process::ExitStatus::from_raw(libc::SIGKILL)), Some(247));
    }
}
