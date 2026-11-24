//! An investigation command the control plane decided may run on this
//! computer (`investigate.exec`), outside any checkout.
//!
//! It runs through the platform shell in the target's folder (a leading `~`
//! is this computer's home), with the worker's environment plus what the
//! request adds. With `stream`, every output line goes back as
//! `workspace.exec.progress` while it runs, so the agent can watch a log
//! while the user reproduces the issue. It ends when it exits, when its time
//! limit passes, or when `investigate.stop` names it; the answer carries what
//! it printed so far. Output is redacted (the worker's own secret-named
//! environment values, the grant credentials it opened and common token
//! formats) and capped before it leaves.
//!
//! A live-system command carries its #398 grant's credential as vault
//! ciphertext. It is opened here with this runtime's vault key into the
//! variable the target names, for this command only; when it does not open,
//! the command does not run.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use autopilot_contracts::harness_credentials::decrypt_harness_credential;
use autopilot_contracts::investigate::{cap_investigation_output, is_investigation_env_var, redact_secrets, INVESTIGATION_OUTPUT_LIMIT};
use autopilot_contracts::worker::{InvestigateExec, WorkspaceExecResult};
use autopilot_worker_kit::paths::{expand_home, home_dir};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::oneshot;

/// Told each output line of a streaming command.
pub type OnLine = Arc<dyn Fn(&str) + Send + Sync>;

/// The running commands `investigate.stop` can end, by request id.
fn running() -> &'static Mutex<HashMap<String, oneshot::Sender<()>>> {
    static RUNNING: OnceLock<Mutex<HashMap<String, oneshot::Sender<()>>>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// End a running command; false when none has that id.
pub fn stop(request_id: &str) -> bool {
    let sender = running().lock().unwrap_or_else(|p| p.into_inner()).remove(request_id);
    sender.is_some_and(|sender| sender.send(()).is_ok())
}

/// Values of this worker's environment that are secrets by name.
fn known_secrets() -> Vec<String> {
    const NAMES: [&str; 5] = ["TOKEN", "SECRET", "KEY", "PASSWORD", "CREDENTIAL"];
    std::env::vars()
        .filter(|(name, _)| {
            let upper = name.to_ascii_uppercase();
            NAMES.iter().any(|part| upper.contains(part))
        })
        .map(|(_, value)| value)
        .filter(|value| value.len() >= 6)
        .collect()
}

fn answer(request_id: &str, ok: bool, detail: impl Into<String>, output: String, exit_code: Option<i64>) -> WorkspaceExecResult {
    WorkspaceExecResult {
        request_id: request_id.to_owned(),
        ok,
        detail: detail.into(),
        output: Some(output),
        screenshot: None,
        checkout: None,
        exit_code,
    }
}

fn shell(command: &str) -> tokio::process::Command {
    if cfg!(windows) {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd
    } else {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}

/// Read lines from one pipe into the shared buffer, telling each to `on_line`.
async fn pump(pipe: impl AsyncRead + Unpin, buffer: Arc<Mutex<String>>, on_line: Option<OnLine>) {
    let mut lines = BufReader::new(pipe).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        {
            let mut text = buffer.lock().unwrap_or_else(|p| p.into_inner());
            text.push_str(&line);
            text.push('\n');
            // Keep memory bounded on a long watch: only the tail is answered.
            if text.len() > INVESTIGATION_OUTPUT_LIMIT * 4 {
                let cut = text.len() - INVESTIGATION_OUTPUT_LIMIT * 2;
                let cut = (cut..text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(text.len());
                text.replace_range(..cut, "");
            }
        }
        if let Some(on_line) = &on_line {
            on_line(&line);
        }
    }
}

#[cfg(unix)]
fn kill_group(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        // The command runs in its own process group: end what it started too.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
}

#[cfg(not(unix))]
fn kill_group(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
}

/// Open the request's grant credentials with the vault key, as variable
/// and value; why not, when one does not open.
fn open_credentials(request: &InvestigateExec, vault_key: Option<&str>) -> Result<Vec<(String, String)>, String> {
    let credentials = request.credentials.as_deref().unwrap_or_default();
    if credentials.is_empty() {
        return Ok(Vec::new());
    }
    let Some(key) = vault_key else {
        return Err("This computer has no vault key, so the grant's credential cannot be opened here. Approve it for the vault in Settings.".to_owned());
    };
    credentials
        .iter()
        .map(|credential| {
            if !is_investigation_env_var(&credential.env_var) {
                return Err(format!("{} cannot hold a credential.", credential.env_var));
            }
            match decrypt_harness_credential(key, &credential.ciphertext) {
                Ok(value) if !value.trim().is_empty() => Ok((credential.env_var.clone(), value)),
                _ => Err(format!("The grant's credential for {} could not be opened on this computer; store it again in Settings › Access.", credential.env_var)),
            }
        })
        .collect()
}

/// Run one investigation command. `progress` gets each redacted output line
/// when the request streams; `vault_key` opens its grant credentials.
pub async fn handle(request: &InvestigateExec, vault_key: Option<&str>, progress: OnLine) -> WorkspaceExecResult {
    let id = request.request_id.as_str();
    let cwd = request.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty()).map(expand_home).unwrap_or_else(home_dir);
    if !cwd.is_dir() {
        return answer(id, false, format!("The folder {} does not exist on this computer.", cwd.display()), String::new(), None);
    }
    let opened = match open_credentials(request, vault_key) {
        Ok(opened) => opened,
        Err(why) => return answer(id, false, why, String::new(), None),
    };
    let mut secrets = known_secrets();
    secrets.extend(opened.iter().map(|(_, value)| value.clone()));
    let known = Arc::new(secrets);
    let mut command = shell(&request.command);
    command.current_dir(&cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    for (name, value) in request.env.iter().flatten() {
        command.env(name, value);
    }
    for (name, value) in &opened {
        command.env(name, value);
    }
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return answer(id, false, format!("Could not start the command: {err}"), String::new(), None),
    };
    let (stop_tx, stop_rx) = oneshot::channel();
    running().lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_owned(), stop_tx);

    let buffer = Arc::new(Mutex::new(String::new()));
    let on_line: Option<OnLine> = request.stream.then(|| {
        let known = known.clone();
        let progress = progress.clone();
        Arc::new(move |line: &str| progress(&redact_secrets(line, &known))) as OnLine
    });
    let stdout = tokio::spawn(pump(child.stdout.take().expect("piped"), buffer.clone(), on_line.clone()));
    let stderr = tokio::spawn(pump(child.stderr.take().expect("piped"), buffer.clone(), on_line));
    let limit = Duration::from_millis(request.timeout_ms.max(1) as u64);

    enum End {
        Exited(Option<i32>),
        TimedOut,
        Stopped,
    }
    let end = tokio::select! {
        status = child.wait() => End::Exited(status.ok().and_then(|status| status.code())),
        _ = tokio::time::sleep(limit) => End::TimedOut,
        _ = stop_rx => End::Stopped,
    };
    if !matches!(end, End::Exited(_)) {
        kill_group(&mut child);
        let _ = child.wait().await;
    }
    running().lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    // The pipes close once the process group is gone; never wait long for them.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = stdout.await;
        let _ = stderr.await;
    })
    .await;
    let text = buffer.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let output = cap_investigation_output(&redact_secrets(&text, &known), INVESTIGATION_OUTPUT_LIMIT);
    match end {
        End::Exited(Some(code)) => answer(id, code == 0, format!("Exited with status {code}."), output, Some(code as i64)),
        End::Exited(None) => answer(id, false, "Ended by a signal.", output, None),
        End::TimedOut => answer(id, false, "Time limit reached", output, None),
        End::Stopped => answer(id, false, "Stopped", output, None),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn request(id: &str, command: &str, stream: bool, timeout_ms: i64) -> InvestigateExec {
        InvestigateExec { request_id: id.into(), command: command.into(), cwd: None, timeout_ms, stream, env: None, credentials: None }
    }

    fn quiet() -> Arc<dyn Fn(&str) + Send + Sync> {
        Arc::new(|_: &str| {})
    }

    #[tokio::test]
    async fn a_command_runs_through_the_shell_and_reports_its_exit() {
        let result = handle(&request("r1", "echo hi && echo err >&2; exit 3", false, 10_000), None, quiet()).await;
        assert!(!result.ok);
        assert_eq!(result.exit_code, Some(3));
        let output = result.output.unwrap();
        assert!(output.contains("hi") && output.contains("err"), "{output}");
    }

    #[tokio::test]
    async fn it_runs_in_the_target_folder_with_the_extra_environment() {
        let dir = tempfile::tempdir().unwrap();
        let mut req = request("r2", "pwd; echo \"$AUTOPILOT_INVESTIGATE_COMMAND\"", false, 10_000);
        req.cwd = Some(dir.path().display().to_string());
        req.env = Some([("AUTOPILOT_INVESTIGATE_COMMAND".to_owned(), "appctl restart".to_owned())].into());
        let result = handle(&req, None, quiet()).await;
        assert!(result.ok);
        let output = result.output.unwrap();
        assert!(output.contains("appctl restart"));
        assert!(output.contains(dir.path().file_name().unwrap().to_str().unwrap()));
    }

    #[tokio::test]
    async fn a_missing_folder_is_answered() {
        let mut req = request("r3", "true", false, 1_000);
        req.cwd = Some("/definitely/not/here".into());
        let result = handle(&req, None, quiet()).await;
        assert!(!result.ok);
        assert!(result.detail.contains("does not exist"));
    }

    #[tokio::test]
    async fn a_stream_sends_redacted_lines_and_stops_on_request() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = lines.clone();
        let progress: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| seen.lock().unwrap().push(line.to_owned()));
        let req = request("r4", "echo start; echo token=abcdef123456; sleep 30", true, 60_000);
        let running = tokio::spawn(async move { handle(&req, None, progress).await });
        for _ in 0..100 {
            if lines.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(stop("r4"));
        let result = tokio::time::timeout(Duration::from_secs(5), running).await.unwrap().unwrap();
        assert_eq!(result.detail, "Stopped");
        assert_eq!(*lines.lock().unwrap(), vec!["start".to_owned(), "token=[redacted]".to_owned()]);
        assert!(!stop("r4"), "a finished command is forgotten");
    }

    #[tokio::test]
    async fn a_grant_credential_is_opened_into_its_variable_and_redacted() {
        use autopilot_contracts::harness_credentials::encrypt_harness_credential;
        use autopilot_contracts::worker::InvestigateCredential;
        let key = autopilot_contracts::harness_credentials::create_vault_key().unwrap();
        let ciphertext = encrypt_harness_credential(&key, "postgres://agent:pa55word-xyz@db/app", None).unwrap();
        let mut req = request("r6", "echo \"url=$DATABASE_URL\"; test -n \"$DATABASE_URL\"", false, 10_000);
        req.credentials = Some(vec![InvestigateCredential { env_var: "DATABASE_URL".into(), ciphertext }]);
        let result = handle(&req, Some(&key), quiet()).await;
        assert!(result.ok, "{}", result.detail);
        let output = result.output.unwrap();
        assert!(!output.contains("pa55word-xyz"), "{output}");
        assert!(output.contains("[redacted]"), "{output}");

        let refused = handle(&req, None, quiet()).await;
        assert!(!refused.ok);
        assert!(refused.detail.contains("vault key"), "{}", refused.detail);
        let other = autopilot_contracts::harness_credentials::create_vault_key().unwrap();
        let refused = handle(&req, Some(&other), quiet()).await;
        assert!(!refused.ok && refused.detail.contains("could not be opened"), "{}", refused.detail);
    }

    #[tokio::test]
    async fn the_time_limit_ends_it() {
        let result = handle(&request("r5", "echo before; sleep 30", false, 300), None, quiet()).await;
        assert_eq!(result.detail, "Time limit reached");
        assert!(result.output.unwrap().contains("before"));
    }
}
