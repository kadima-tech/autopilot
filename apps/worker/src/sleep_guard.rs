//! Keeps the machine awake while runs are in flight, so a laptop going to
//! sleep does not stall work. Held only while the count is above zero.
//!
//! macOS: `caffeinate -i -w <pid>` (it also exits by itself if the worker
//! dies). Linux: `systemd-inhibit` holding a long sleep. Elsewhere, or when
//! the tool is missing, nothing.

use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

pub fn inhibitor_command(os: &str, pid: u32) -> Option<(&'static str, Vec<String>)> {
    match os {
        "macos" => Some(("caffeinate", vec!["-i".into(), "-w".into(), pid.to_string()])),
        "linux" => Some((
            "systemd-inhibit",
            ["--what=idle:sleep", "--who=Autopilot", "--why=Runs in progress", "sleep", "2147483647"].iter().map(|s| (*s).to_owned()).collect(),
        )),
        _ => None,
    }
}

#[derive(Default)]
pub struct SleepGuard {
    child: Mutex<Option<Child>>,
}

impl SleepGuard {
    /// Hold the inhibitor while `active_runs > 0`; release it at zero.
    pub fn update(&self, active_runs: usize) {
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        if active_runs == 0 {
            if let Some(mut held) = child.take() {
                let _ = held.kill();
                let _ = held.wait();
            }
            return;
        }
        if let Some(held) = child.as_mut() {
            // A tool that exited on its own is spawned again.
            if matches!(held.try_wait(), Ok(None)) {
                return;
            }
        }
        *child = inhibitor_command(std::env::consts::OS, std::process::id()).and_then(|(command, args)| {
            Command::new(command).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()
        });
    }

    pub fn stop(&self) {
        self.update(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_has_its_inhibitor() {
        assert_eq!(inhibitor_command("macos", 42).unwrap(), ("caffeinate", vec!["-i".to_owned(), "-w".to_owned(), "42".to_owned()]));
        assert_eq!(inhibitor_command("linux", 1).unwrap().0, "systemd-inhibit");
        assert!(inhibitor_command("windows", 1).is_none());
    }
}
