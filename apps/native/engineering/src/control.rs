//! The `--control` channel: [`Control`] lines on stdin, [`ControlEvent`]
//! lines on stdout (see `autopilot_shared::surface`).

use autopilot_shared::surface::{decode, encode, Control, ControlEvent};
use std::io::{BufRead, Write};
use std::thread;

pub enum ControlInput {
    Message(Control),
    /// stdin closed: the driver is gone, so the window closes too.
    Gone,
}

pub fn listen(mut on_input: impl FnMut(ControlInput) + Send + 'static) {
    thread::Builder::new()
        .name("autopilot-control".to_owned())
        .spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                if let Some(message) = decode::<Control>(&line) {
                    on_input(ControlInput::Message(message));
                }
            }
            on_input(ControlInput::Gone);
        })
        .expect("spawn control thread");
}

pub fn send(message: &ControlEvent) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{}", encode(message));
    let _ = stdout.flush();
}
