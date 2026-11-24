//! Keeps the machine awake while runs are in flight, so a laptop going to
//! sleep does not stall work. Held only while the count is above zero.
//!
//! macOS: `caffeinate -i -w <pid>` (it also exits by itself if the worker
//! dies). Linux: `systemd-inhibit` holding a long sleep. Windows: PowerShell
//! holding `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`
//! until the worker exits (the request ends with the thread that made it).
//! Elsewhere, or when the tool is missing, nothing.

use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

pub fn inhibitor_command(os: &str, pid: u32) -> Option<(&'static str, Vec<String>)> {
    match os {
        "macos" => Some(("caffeinate", vec!["-i".into(), "-w".into(), pid.to_string()])),
        "linux" => Some((
            "systemd-inhibit",
            ["--what=idle:sleep", "--who=Autopilot", "--why=Runs in progress", "sleep", "2147483647"].iter().map(|s| (*s).to_owned()).collect(),
        )),
        "windows" => Some((
            "powershell.exe",
            vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), WINDOWS_INHIBITOR.replace("{pid}", &pid.to_string())],
        )),
        _ => None,
    }
}

/// 0x80000001 is `ES_CONTINUOUS | ES_SYSTEM_REQUIRED`: no idle sleep, the
/// display may still turn off. `Wait-Process` returns when the worker exits.
const WINDOWS_INHIBITOR: &str = "Add-Type -Namespace Autopilot -Name Power -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern uint SetThreadExecutionState(uint flags);'; [void][Autopilot.Power]::SetThreadExecutionState([uint32]2147483649); Wait-Process -Id {pid}";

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
        let (program, args) = inhibitor_command("windows", 42).unwrap();
        assert_eq!(program, "powershell.exe");
        assert!(args.last().unwrap().ends_with("SetThreadExecutionState([uint32]2147483649); Wait-Process -Id 42"));
        assert!(inhibitor_command("freebsd", 1).is_none());
    }
}
