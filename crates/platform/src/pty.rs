use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Stdio;
use std::sync::Arc;

use tokio::io::unix::AsyncFd;
use tokio::process::{Child, Command};

fn set_cloexec(fd: i32) {
    // SAFETY: fcntl on a descriptor this process just opened.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
}

fn window(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }
}

fn open(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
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

/// The shell the user logs in with.
pub fn login_shell() -> String {
    let configured = std::env::var("SHELL").unwrap_or_default();
    match configured.trim() {
        "" => if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/bash" }.to_owned(),
        configured => configured.to_owned(),
    }
}

/// What programs in a terminal look for.
pub fn terminal_env(cols: u16, rows: u16) -> Vec<(&'static str, String)> {
    let term = std::env::var("TERM").ok().filter(|term| !term.is_empty() && term != "dumb");
    vec![
        ("TERM", term.unwrap_or_else(|| "xterm-256color".into())),
        ("COLORTERM", "truecolor".into()),
        ("LANG", std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into())),
        ("COLUMNS", cols.to_string()),
        ("LINES", rows.to_string()),
    ]
}

/// The controlling side of a terminal. Dropping the last clone hangs up what runs in it.
#[derive(Clone)]
pub struct Pty(Arc<AsyncFd<OwnedFd>>);

impl Pty {
    /// Starts a command as the leader of its own session, in a new terminal of this size.
    pub fn spawn(command: &mut Command, cols: u16, rows: u16) -> io::Result<(Child, Pty)> {
        let (controller, device) = open(cols, rows)?;
        command.envs(terminal_env(cols, rows)).stdin(Stdio::from(device.try_clone()?)).stdout(Stdio::from(device.try_clone()?)).stderr(Stdio::from(device));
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
        // SAFETY: the controller is ours; non-blocking for the reactor, which owns it from here on.
        let controller = unsafe {
            let flags = libc::fcntl(controller.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(controller.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
            AsyncFd::register(controller).map_err(io::Error::from)?
        };
        Ok((child, Pty(Arc::new(controller))))
    }

    /// What the terminal shows next; 0 once everything in it has ended.
    pub async fn read(&self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            // SAFETY: reading into a buffer the caller lends.
            let read = self.0.readable().await?.try_io(|fd| match unsafe { libc::read(fd.as_raw_fd(), into.as_mut_ptr().cast(), into.len()) } {
                n if n >= 0 => Ok(n as usize),
                _ => Err(io::Error::last_os_error()),
            });
            match read {
                Err(_would_block) => {}
                Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => {}
                // Every holder of the other side has closed it.
                Ok(Err(err)) if err.raw_os_error() == Some(libc::EIO) => return Ok(0),
                Ok(read) => return read,
            }
        }
    }

    pub async fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            // SAFETY: writing from a buffer the caller lends.
            let written = self.0.writable().await?.try_io(|fd| match unsafe { libc::write(fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) } {
                n if n >= 0 => Ok(n as usize),
                _ => Err(io::Error::last_os_error()),
            });
            match written {
                Err(_would_block) => {}
                Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => {}
                Ok(written) => bytes = &bytes[written?..],
            }
        }
        Ok(())
    }

    /// What runs in the terminal hears of its new size.
    pub fn resize(&self, cols: u16, rows: u16) {
        let size = window(cols, rows);
        // SAFETY: TIOCSWINSZ on the controller this value owns.
        unsafe { libc::ioctl(self.0.get_ref().as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
    }
}
