//! Short commands whose whole output is wanted: version probes, `git`,
//! keychain helpers. Long-running harness processes go through
//! [`crate::process::stream_process`] instead.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::env::Env;

/// How to run one short command.
#[derive(Default)]
pub struct CommandOptions<'a> {
    pub cwd: Option<&'a Path>,
    /// Added to the worker's environment.
    pub env: Vec<(String, String)>,
    /// Replaces the worker's environment entirely.
    pub full_env: Option<&'a Env>,
    /// Killed (SIGKILL) after this long.
    pub timeout: Option<Duration>,
    /// Written to stdin, which is then closed.
    pub stdin: Option<&'a [u8]>,
}

/// What a finished command produced. A command that could not be started,
/// or was killed, reports code 1 and says why in `stderr`.
#[derive(Debug, Clone, Default)]
pub struct CommandOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// The binary could not be started at all (not found, not executable).
    pub spawn_failed: bool,
}

impl CommandOutput {
    pub fn ok(&self) -> bool {
        self.code == 0 && !self.timed_out && !self.spawn_failed
    }
}

/// A command that failed, worded like Node's `execFile` error so messages
/// reaching the control plane read the same: `Command failed: git …\n<stderr>`.
#[derive(Debug, Clone)]
pub struct CommandError {
    pub command: String,
    pub output: CommandOutput,
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.output.spawn_failed {
            return write!(f, "{}", self.output.stderr.trim());
        }
        write!(f, "Command failed: {}", self.command)?;
        let stderr = self.output.stderr.trim_end();
        if !stderr.is_empty() {
            write!(f, "\n{stderr}")?;
        }
        Ok(())
    }
}

impl std::error::Error for CommandError {}

/// Run a command to completion and collect its output; never fails.
pub async fn output<S: AsRef<str>>(binary: &str, args: &[S], options: CommandOptions<'_>) -> CommandOutput {
    let mut command = Command::new(binary);
    command.args(args.iter().map(AsRef::as_ref));
    if let Some(cwd) = options.cwd {
        command.current_dir(cwd);
    }
    if let Some(env) = options.full_env {
        command.env_clear().envs(env);
    }
    command.envs(options.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    command
        .stdin(if options.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            return CommandOutput { code: 1, stderr: format!("spawn {binary} {}", spawn_reason(&err)), spawn_failed: true, ..Default::default() }
        }
    };
    if let (Some(input), Some(mut stdin)) = (options.stdin, child.stdin.take()) {
        let input = input.to_vec();
        tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        });
    }
    let waited = child.wait_with_output();
    let result = match options.timeout {
        Some(limit) => match tokio::time::timeout(limit, waited).await {
            Ok(result) => result,
            Err(_) => {
                return CommandOutput { code: 1, stderr: format!("{binary} timed out after {}ms", limit.as_millis()), timed_out: true, ..Default::default() }
            }
        },
        None => waited.await,
    };
    match result {
        Ok(out) => CommandOutput {
            code: out.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            timed_out: false,
            spawn_failed: false,
        },
        Err(err) => CommandOutput { code: 1, stderr: err.to_string(), spawn_failed: true, ..Default::default() },
    }
}

fn spawn_reason(err: &std::io::Error) -> &'static str {
    match err.kind() {
        std::io::ErrorKind::NotFound => "ENOENT",
        std::io::ErrorKind::PermissionDenied => "EACCES",
        _ => "failed",
    }
}

/// Run a command and return its trimmed stdout, or a [`CommandError`].
pub async fn run<S: AsRef<str>>(binary: &str, args: &[S], options: CommandOptions<'_>) -> Result<String, CommandError> {
    let out = output(binary, args, options).await;
    if out.ok() {
        Ok(out.stdout.trim().to_owned())
    } else {
        let command = std::iter::once(binary).chain(args.iter().map(AsRef::as_ref)).collect::<Vec<_>>().join(" ");
        Err(CommandError { command, output: out })
    }
}
