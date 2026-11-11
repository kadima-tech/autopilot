//! The surface side of the shell line protocol (see `autopilot_shared::surface`).

use autopilot_shared::surface::{decode, encode, ShellToSurface, SurfaceToShell};
use std::io::{BufRead, Write};
use std::thread;

pub enum ShellInput {
    Message(ShellToSurface),
    /// stdin closed: the shell exited or crashed, so the surface must too.
    Gone,
}

pub fn listen(mut on_input: impl FnMut(ShellInput) + Send + 'static) {
    thread::Builder::new()
        .name("autopilot-shell-ipc".to_owned())
        .spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                if let Some(message) = decode::<ShellToSurface>(&line) {
                    on_input(ShellInput::Message(message));
                }
            }
            on_input(ShellInput::Gone);
        })
        .expect("spawn ipc thread");
}

pub fn send(message: &SurfaceToShell) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{}", encode(message));
    let _ = stdout.flush();
}
