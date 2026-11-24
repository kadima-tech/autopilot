//! How long a harness may run, and the one place a harness process is spawned
//! and watched.
//!
//! What signals a stuck harness is silence, not age: a harness that is working
//! keeps streaming events. So a run is stopped when it has produced no output
//! for `idle`, and only a generous `max` backstop bounds its total length.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::{sleep, Instant};
use tokio_util::sync::CancellationToken;

use crate::buffers::{append_tail, LineBuffer, MAX_STDERR_CHARS};
use crate::env::Env;

/// How long a tool call waits for the user before the approval hook denies it.
pub const APPROVAL_WAIT_MS: u64 = 25 * 60 * 1000;
/// Silence that ends a run: room for a long tool call and an approval wait.
pub const DEFAULT_HARNESS_IDLE_MS: u64 = APPROVAL_WAIT_MS + 5 * 60_000;
/// The backstop for a harness that keeps talking but never finishes.
pub const DEFAULT_HARNESS_MAX_MS: u64 = 8 * 60 * 60_000;
/// How long a stopped harness gets to exit after SIGTERM before it is SIGKILLed.
pub const HARNESS_KILL_GRACE: Duration = Duration::from_secs(10);
/// How long output is still read after the process itself has exited (a
/// grandchild can hold the pipes open).
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessLimits {
    /// Stop the run after this long without any output.
    pub idle: Duration,
    /// Stop the run after this long in total.
    pub max: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessTimeout {
    Idle,
    Max,
}

fn positive_ms(value: Option<String>) -> Option<Duration> {
    let parsed: f64 = value?.trim().parse().ok()?;
    (parsed.is_finite() && parsed > 0.0).then(|| Duration::from_millis(parsed as u64))
}

/// The limits in effect: `AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS` and
/// `AUTOPILOT_HARNESS_TIMEOUT_MS` (the total), overridden per call.
pub fn harness_limits(idle: Option<Duration>, max: Option<Duration>) -> HarnessLimits {
    HarnessLimits {
        idle: idle
            .or_else(|| positive_ms(std::env::var("AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS").ok()))
            .unwrap_or(Duration::from_millis(DEFAULT_HARNESS_IDLE_MS)),
        max: max
            .or_else(|| positive_ms(std::env::var("AUTOPILOT_HARNESS_TIMEOUT_MS").ok()))
            .unwrap_or(Duration::from_millis(DEFAULT_HARNESS_MAX_MS)),
    }
}

fn duration(value: Duration) -> String {
    let ms = value.as_millis() as f64;
    let minutes = (ms / 60_000.0).round() as u64;
    if minutes >= 120 && minutes.is_multiple_of(60) {
        return format!("{} hours", minutes / 60);
    }
    if minutes >= 1 {
        return format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" });
    }
    format!("{}s", ((ms / 1000.0).round() as u64).max(1))
}

/// Why a harness was stopped, in words a user can act on.
pub fn timeout_message(harness: &str, timeout: HarnessTimeout, limits: HarnessLimits) -> String {
    match timeout {
        HarnessTimeout::Idle => {
            format!("{harness} stopped after {} without any output (AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS)", duration(limits.idle))
        }
        HarnessTimeout::Max => format!("{harness} stopped after running for {} (AUTOPILOT_HARNESS_TIMEOUT_MS)", duration(limits.max)),
    }
}

/// The longest command line Windows starts a program with (`CreateProcess`,
/// in UTF-16 units); a `.cmd` or `.bat` file goes through cmd.exe, whose
/// limit is lower.
pub const WINDOWS_COMMAND_LINE_MAX: usize = 32_767;
pub const WINDOWS_BATCH_COMMAND_LINE_MAX: usize = 8_191;

/// Whether `binary args…` fits on one command line here. Only Windows has a
/// limit a long prompt can reach; quoting is counted generously.
pub fn fits_command_line(binary: &str, args: &[String]) -> bool {
    !cfg!(windows) || fits_windows_command_line(binary, args)
}

pub fn fits_windows_command_line(binary: &str, args: &[String]) -> bool {
    let units = |text: &str| text.encode_utf16().count() + 3 + text.matches(['"', '\\']).count();
    let total = units(binary) + args.iter().map(|arg| units(arg)).sum::<usize>();
    let lower = binary.to_ascii_lowercase();
    let limit = if lower.ends_with(".cmd") || lower.ends_with(".bat") { WINDOWS_BATCH_COMMAND_LINE_MAX } else { WINDOWS_COMMAND_LINE_MAX };
    total < limit
}

/// How a streamed process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamResult {
    pub code: i32,
    pub stderr: String,
    /// Set when the watchdog stopped the process.
    pub timeout: Option<HarnessTimeout>,
    pub aborted: bool,
}

/// Where a streamed process's output goes.
pub struct StreamHandlers<'a, 'b> {
    pub on_line: &'a mut (dyn FnMut(&str) + Send + 'a),
    pub on_stderr: Option<&'b mut (dyn FnMut(&str) + Send + 'b)>,
}

/// Ask a child to stop: SIGTERM where there is one. Windows has no SIGTERM,
/// and stopping only the child would leave what it started running (node
/// behind an npm `.cmd` shim, a harness's own tool processes), so there the
/// whole process tree is ended.
pub fn terminate(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: `kill` with a pid this process spawned and has not reaped.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        return;
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        kill_tree(pid);
    }
    let _ = child.start_kill();
}

/// End a Windows process and every process it started (`taskkill /T /F`).
#[cfg(windows)]
pub fn kill_tree(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Spawn a process, stream its stdout line by line and keep a stderr tail.
///
/// Any output counts as activity. A process stopped by the watchdog or by
/// cancellation gets SIGTERM, then SIGKILL if it has not exited after
/// [`HARNESS_KILL_GRACE`], so a harness that ignores SIGTERM cannot hang the run.
pub async fn stream_process(
    binary: &str,
    args: &[String],
    cwd: &Path,
    env: &Env,
    cancel: &CancellationToken,
    limits: HarnessLimits,
    handlers: StreamHandlers<'_, '_>,
) -> std::io::Result<StreamResult> {
    if cancel.is_cancelled() {
        return Ok(StreamResult { code: 1, stderr: "cancelled by user".to_owned(), timeout: None, aborted: true });
    }
    let StreamHandlers { on_line, mut on_stderr } = handlers;
    let mut child = Command::new(binary)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr_pipe = child.stderr.take().expect("stderr is piped");

    let mut lines = LineBuffer::new();
    let mut stderr = String::new();
    let mut timeout: Option<HarnessTimeout> = None;
    let mut stopped = false;
    let mut status: Option<std::process::ExitStatus> = None;
    let (mut stdout_open, mut stderr_open) = (true, true);
    let mut out_buf = vec![0u8; 64 * 1024];
    let mut err_buf = vec![0u8; 16 * 1024];

    let idle = sleep(limits.idle);
    let total = sleep(limits.max);
    let kill = sleep(Duration::from_secs(u64::from(u32::MAX)));
    let drain = sleep(Duration::from_secs(u64::from(u32::MAX)));
    tokio::pin!(idle, total, kill, drain);
    let mut kill_armed = false;
    let mut terminated = false;
    let mut drain_armed = false;

    loop {
        if !stdout_open && !stderr_open && status.is_some() {
            break;
        }
        tokio::select! {
            read = stdout.read(&mut out_buf), if stdout_open => match read {
                Ok(0) | Err(_) => stdout_open = false,
                Ok(n) => {
                    idle.as_mut().reset(Instant::now() + limits.idle);
                    lines.push(&out_buf[..n], &mut |line| on_line(line));
                }
            },
            read = stderr_pipe.read(&mut err_buf), if stderr_open => match read {
                Ok(0) | Err(_) => stderr_open = false,
                Ok(n) => {
                    idle.as_mut().reset(Instant::now() + limits.idle);
                    let text = String::from_utf8_lossy(&err_buf[..n]).into_owned();
                    append_tail(&mut stderr, &text, MAX_STDERR_CHARS);
                    if let Some(handler) = on_stderr.as_mut() {
                        handler(&text);
                    }
                }
            },
            exited = child.wait(), if status.is_none() => {
                status = Some(exited?);
                drain.as_mut().reset(Instant::now() + DRAIN_AFTER_EXIT);
                drain_armed = true;
            },
            _ = &mut idle, if !stopped && status.is_none() => {
                timeout = Some(HarnessTimeout::Idle);
                stopped = true;
            },
            _ = &mut total, if !stopped && status.is_none() => {
                timeout = Some(HarnessTimeout::Max);
                stopped = true;
            },
            _ = cancel.cancelled(), if !stopped && status.is_none() => {
                stopped = true;
            },
            _ = &mut kill, if kill_armed && status.is_none() => {
                let _ = child.start_kill();
                kill_armed = false;
            },
            _ = &mut drain, if drain_armed => break,
        }
        if stopped && !terminated && status.is_none() {
            // SIGTERM once, then SIGKILL after the grace period.
            terminate(&mut child);
            kill.as_mut().reset(Instant::now() + HARNESS_KILL_GRACE);
            kill_armed = true;
            terminated = true;
        }
    }
    let mut flush = |line: &str| on_line(line);
    lines.finish(&mut flush);
    let code = status.and_then(|status| status.code()).unwrap_or(1);
    Ok(StreamResult { code, stderr, timeout, aborted: cancel.is_cancelled() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_messages_name_the_limit() {
        let limits = HarnessLimits { idle: Duration::from_secs(30 * 60), max: Duration::from_secs(8 * 3600) };
        assert_eq!(
            timeout_message("claude", HarnessTimeout::Idle, limits),
            "claude stopped after 30 minutes without any output (AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS)"
        );
        assert_eq!(
            timeout_message("codex", HarnessTimeout::Max, limits),
            "codex stopped after running for 8 hours (AUTOPILOT_HARNESS_TIMEOUT_MS)"
        );
        assert_eq!(duration(Duration::from_millis(1500)), "2s");
        assert_eq!(duration(Duration::from_secs(60)), "1 minute");
    }

    #[test]
    fn a_windows_command_line_has_a_limit_and_cmd_files_a_lower_one() {
        let short = vec!["-p".to_owned(), "hello".to_owned()];
        assert!(fits_windows_command_line("claude.exe", &short));
        let long = vec!["x".repeat(10_000)];
        assert!(fits_windows_command_line("claude.exe", &long));
        assert!(!fits_windows_command_line("claude.cmd", &long));
        assert!(!fits_windows_command_line("claude.exe", &[long[0].repeat(4)]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn streams_lines_and_reports_the_exit_code() {
        let mut lines = Vec::new();
        let mut on_line = |line: &str| lines.push(line.to_owned());
        let env = crate::env::process_env();
        let result = stream_process(
            "/bin/sh",
            &["-c".into(), "echo one; echo two >&2; printf three; exit 3".into()],
            Path::new("."),
            &env,
            &CancellationToken::new(),
            harness_limits(None, None),
            StreamHandlers { on_line: &mut on_line, on_stderr: None },
        )
        .await
        .unwrap();
        assert_eq!(lines, ["one", "three"]);
        assert_eq!(result.code, 3);
        assert_eq!(result.stderr, "two\n");
        assert_eq!(result.timeout, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn silence_stops_the_process() {
        let mut on_line = |_: &str| {};
        let env = crate::env::process_env();
        let limits = HarnessLimits { idle: Duration::from_millis(200), max: Duration::from_secs(60) };
        let result = stream_process(
            "/bin/sh",
            &["-c".into(), "sleep 30".into()],
            Path::new("."),
            &env,
            &CancellationToken::new(),
            limits,
            StreamHandlers { on_line: &mut on_line, on_stderr: None },
        )
        .await
        .unwrap();
        assert_eq!(result.timeout, Some(HarnessTimeout::Idle));
        assert!(!result.aborted);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_stops_the_process() {
        let mut on_line = |_: &str| {};
        let env = crate::env::process_env();
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(100)).await;
            trigger.cancel();
        });
        let result = stream_process(
            "/bin/sh",
            &["-c".into(), "sleep 30".into()],
            Path::new("."),
            &env,
            &cancel,
            harness_limits(None, None),
            StreamHandlers { on_line: &mut on_line, on_stderr: None },
        )
        .await
        .unwrap();
        assert!(result.aborted);
        assert_eq!(result.timeout, None);
    }
}
