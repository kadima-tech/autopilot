#[cfg(unix)]
use std::process::Stdio;

use tokio::process::{Child, Command};

/// A command that leads its own process group. The group ends when this is dropped, and also when this worker dies.
pub struct Guarded {
    pub child: Child,
    #[cfg(unix)]
    leader: Option<u32>,
    /// Sits in the group and waits for the other end of its input to close. While it lives, the group's number is not given to another.
    #[cfg(unix)]
    guard: Option<Child>,
}

impl Guarded {
    pub fn spawn(command: &mut Command) -> std::io::Result<Guarded> {
        command.kill_on_drop(true);
        #[cfg(unix)]
        {
            let child = command.process_group(0).spawn()?;
            let leader = child.id();
            let guard = leader.and_then(|leader| {
                let mut guard = Command::new("/bin/sh");
                guard.args(["-c", "read -r _; kill -KILL 0"]).env_clear().current_dir("/").process_group(leader as i32);
                guard.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn().ok()
            });
            Ok(Guarded { child, leader, guard })
        }
        #[cfg(not(unix))]
        Ok(Guarded { child: command.spawn()? })
    }

    /// Ends the command and everything it started that did not leave its group.
    pub fn end(&mut self) {
        #[cfg(unix)]
        if let Some(leader) = self.leader.take().filter(|_| self.guard.is_some() || self.child.id().is_some()) {
            autopilot_platform::groups::signal_group(leader, libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(pid) = self.child.id() {
            autopilot_worker_kit::process::kill_tree(pid);
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    fn runs(pid: u32) -> bool {
        // SAFETY: signal 0 only asks whether the process is there.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    async fn ends(pid: u32) -> bool {
        for _ in 0..200 {
            if !runs(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    }

    async fn started() -> (Guarded, u32) {
        let mut guarded = Guarded::spawn(Command::new("sh").args(["-c", "sleep 60 & echo $!; wait"]).stdout(Stdio::piped())).unwrap();
        let mut lines = tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(guarded.child.stdout.take().unwrap()));
        let pid = lines.next_line().await.unwrap().unwrap().parse().unwrap();
        (guarded, pid)
    }

    #[tokio::test]
    async fn what_a_command_started_ends_with_it() {
        let (guarded, inner) = started().await;
        assert!(runs(inner));
        drop(guarded);
        assert!(ends(inner).await);
    }

    #[tokio::test]
    async fn a_command_ends_when_nobody_holds_its_guard_any_more() {
        let (mut guarded, inner) = started().await;
        drop(guarded.guard.as_mut().unwrap().stdin.take());
        assert!(ends(inner).await, "as when the worker's process dies");
    }
}
