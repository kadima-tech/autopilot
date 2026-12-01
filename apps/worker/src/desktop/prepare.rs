//! Getting a desktop's image onto the computer in the background: a Tart
//! pull, or a Linux image build or pull. `start` never blocks the agent; it
//! asks again with `status`, and `start` once the image is there.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Result};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;

/// One background job: its last progress line, or why it failed.
#[derive(Default)]
struct Job {
    progress: String,
    error: Option<String>,
}

/// Where a job reports how far it got.
#[derive(Clone)]
pub struct Progress(Arc<Mutex<Job>>);

impl Progress {
    pub fn set(&self, line: &str) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).progress = line.to_owned();
    }
}

fn jobs() -> &'static Mutex<HashMap<String, Progress>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Progress>>> = OnceLock::new();
    JOBS.get_or_init(Default::default)
}

/// Run `work` in the background under `key`, unless one is already running for it.
/// A job that finishes is forgotten; one that fails stays, so `status` can say why.
pub fn start<F, Fut>(key: &str, work: F)
where
    F: FnOnce(Progress) -> Fut,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    let progress = {
        let mut table = jobs().lock().unwrap_or_else(|p| p.into_inner());
        if table.get(key).is_some_and(|job| job.0.lock().unwrap_or_else(|p| p.into_inner()).error.is_none()) {
            return;
        }
        let progress = Progress(Default::default());
        table.insert(key.to_owned(), progress.clone());
        progress
    };
    let (key, job) = (key.to_owned(), work(progress.clone()));
    tokio::spawn(async move {
        match job.await {
            Ok(()) => {
                jobs().lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            }
            Err(err) => progress.0.lock().unwrap_or_else(|p| p.into_inner()).error = Some(err.to_string()),
        }
    });
}

/// How the job under `key` is going: `None` when none runs or ran.
pub fn status(key: &str) -> Option<Result<String, String>> {
    let table = jobs().lock().unwrap_or_else(|p| p.into_inner());
    let job = table.get(key)?.0.lock().unwrap_or_else(|p| p.into_inner());
    Some(match &job.error {
        Some(error) => Err(error.clone()),
        None => Ok(if job.progress.is_empty() { "starting".to_owned() } else { job.progress.clone() }),
    })
}

/// Forget a failed job so the next `start` tries again.
pub fn forget_failed(key: &str) {
    let mut table = jobs().lock().unwrap_or_else(|p| p.into_inner());
    if table.get(key).is_some_and(|job| job.0.lock().unwrap_or_else(|p| p.into_inner()).error.is_some()) {
        table.remove(key);
    }
}

/// Run `program args` (in `cwd`), reporting each line it prints as progress.
/// A failure names its last error line, `what` saying what was being done.
pub async fn run_reporting(program: &Path, args: &[String], cwd: Option<&Path>, progress: &Progress, what: &str) -> Result<()> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (out_last, err_last) = tokio::join!(follow(stdout, progress), follow(stderr, progress));
    let status = child.wait().await?;
    if !status.success() {
        let reason = if err_last.is_empty() { out_last } else { err_last };
        bail!("{what} failed: {}", if reason.is_empty() { status.to_string() } else { reason });
    }
    Ok(())
}

/// Report each non-empty line; return the last.
async fn follow(stream: impl AsyncRead + Unpin, progress: &Progress) -> String {
    let mut lines = BufReader::new(stream).lines();
    let mut last = String::new();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if !line.is_empty() {
            progress.set(line);
            last = line.to_owned();
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn reports_progress_and_keeps_a_failure() {
        let key = "test:prepare";
        start(key, |progress| async move {
            run_reporting(Path::new("/bin/sh"), &["-c".into(), "echo step one; echo boom >&2; exit 3".into()], None, &progress, "the test job").await
        });
        let mut outcome = None;
        for _ in 0..100 {
            if let Some(Err(error)) = status(key) {
                outcome = Some(error);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(outcome.as_deref(), Some("the test job failed: boom"));
        forget_failed(key);
        assert!(status(key).is_none());
    }

    #[tokio::test]
    async fn a_finished_job_is_forgotten() {
        let key = "test:prepare-ok";
        start(key, |progress| async move { run_reporting(Path::new("/bin/sh"), &["-c".into(), "echo done".into()], None, &progress, "ok").await });
        for _ in 0..100 {
            if status(key).is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the job is still listed");
    }
}
