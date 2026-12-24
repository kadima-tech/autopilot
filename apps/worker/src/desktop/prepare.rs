use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Result};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use tokio::task::AbortHandle;

#[derive(Default)]
struct Job {
    progress: String,
    error: Option<String>,
    work: Option<AbortHandle>,
}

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
    let (key, job, told) = (key.to_owned(), work(progress.clone()), progress.clone());
    let work = tokio::spawn(async move {
        match job.await {
            Ok(()) => {
                jobs().lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            }
            Err(err) => told.0.lock().unwrap_or_else(|p| p.into_inner()).error = Some(err.to_string()),
        }
    });
    progress.0.lock().unwrap_or_else(|p| p.into_inner()).work = Some(work.abort_handle());
}

/// Stops the jobs whose key starts with `prefix`, but for those in `keep`.
pub fn stop_others(prefix: &str, keep: &[String]) {
    jobs().lock().unwrap_or_else(|p| p.into_inner()).retain(|key, job| {
        let stays = !key.starts_with(prefix) || keep.contains(key);
        if !stays {
            if let Some(work) = &job.0.lock().unwrap_or_else(|p| p.into_inner()).work {
                work.abort();
            }
        }
        stays
    });
}

pub fn status(key: &str) -> Option<Result<String, String>> {
    let table = jobs().lock().unwrap_or_else(|p| p.into_inner());
    let job = table.get(key)?.0.lock().unwrap_or_else(|p| p.into_inner());
    Some(match &job.error {
        Some(error) => Err(error.clone()),
        None => Ok(if job.progress.is_empty() { "starting".to_owned() } else { job.progress.clone() }),
    })
}

pub fn forget_failed(key: &str) {
    let mut table = jobs().lock().unwrap_or_else(|p| p.into_inner());
    if table.get(key).is_some_and(|job| job.0.lock().unwrap_or_else(|p| p.into_inner()).error.is_some()) {
        table.remove(key);
    }
}

/// `None` when what the job makes is there; otherwise what the job is doing, or why it failed. After a failure the next call starts again.
pub fn ensure<F, Fut>(key: &str, there: bool, work: F) -> Option<Result<String, String>>
where
    F: FnOnce(Progress) -> Fut,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    match status(key) {
        Some(Err(problem)) => {
            forget_failed(key);
            Some(Err(problem))
        }
        None if there => None,
        None => {
            start(key, work);
            status(key).or(Some(Ok("starting".to_owned())))
        }
        doing => doing,
    }
}

pub async fn run_reporting(program: &Path, args: &[String], cwd: Option<&Path>, progress: &Progress, what: &str) -> Result<()> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    follow_reporting(command, progress, what).await
}

pub async fn follow_reporting(mut command: Command, progress: &Progress, what: &str) -> Result<()> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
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
    async fn what_is_missing_is_made_once_and_tells_when_it_failed() {
        let key = "test:prepare-ensure";
        let call = |there| ensure(key, there, |_| async { anyhow::bail!("no space left") });
        assert_eq!(call(true), None);
        assert_eq!(call(false), Some(Ok("starting".into())));
        while matches!(status(key), Some(Ok(_))) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(call(false), Some(Err("no space left".into())));
        assert_eq!(status(key), None);
    }

    #[tokio::test]
    async fn a_job_nobody_needs_any_more_is_stopped() {
        let ended = Arc::new(());
        for key in ["test:stop-a", "test:stop-b", "test:other"] {
            let held = ended.clone();
            start(key, |_| async move {
                let _held = held;
                std::future::pending().await
            });
        }
        stop_others("test:stop-", &["test:stop-b".into()]);
        while Arc::strong_count(&ended) > 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(["test:stop-a", "test:stop-b", "test:other"].map(|key| status(key).is_some()), [false, true, true]);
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
