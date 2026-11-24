//! A playbook command a reviewer asked to run in a workstream's checkout,
//! without a shell.
//!
//! The checkout is the path the control plane named (a shared data
//! directory), this runtime's own worktree, or one prepared for the request
//! when the control plane sent a `checkout` (see `checkout.rs`). `{out}` is a
//! PNG to write and `{route}` the screen, for a capture. A missing checkout, a
//! command that cannot start and a non-zero exit are all answered, never
//! raised, so the reviewer sees why; `checkout` in the answer says which.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use autopilot_contracts::command_line::{fill_command_placeholders, split_command_line};
use autopilot_contracts::worker::{ExecCheckout, ExecScreenshot, WorkspaceExec, WorkspaceExecResult};
use base64::Engine;
use tokio::io::AsyncReadExt;

use crate::workspace::{workstream_home, GitTransport};

const OUTPUT_TAIL: usize = 6000;
/// Under the control plane's 15-minute wait, so the command is killed here first.
const RUN_LIMIT: Duration = Duration::from_secs(14 * 60);
const MAX_SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;

fn tail(text: &str) -> String {
    let start = text.len().saturating_sub(OUTPUT_TAIL);
    let start = (start..=text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(text.len());
    text[start..].to_owned()
}

fn answer(request_id: &str, ok: bool, detail: impl Into<String>, output: Option<String>, screenshot: Option<ExecScreenshot>) -> WorkspaceExecResult {
    WorkspaceExecResult { request_id: request_id.to_owned(), ok, detail: detail.into(), output, screenshot, checkout: None, exit_code: None }
}

/// The command in the checkout this runtime already has.
pub async fn exec_in_workspace(request: &WorkspaceExec, transport: &GitTransport, limit: Duration) -> WorkspaceExecResult {
    let id = &request.request_id;
    let cwd = request
        .workspace
        .as_ref()
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .unwrap_or_else(|| workstream_home(transport, &request.workstream_id));
    if !cwd.exists() {
        let mut missing = answer(id, false, "This computer has no checkout of the workstream, and the control plane did not ask it to prepare one.", None, None);
        missing.checkout = Some(ExecCheckout::NoCheckout);
        return missing;
    }
    let mut result = exec_in(request, &cwd, limit).await;
    result.checkout = Some(ExecCheckout::Existing);
    result
}

/// What a request runs with beyond the request itself.
pub struct ExecContext<'a> {
    pub transport: &'a GitTransport,
    /// Opens the forge credential sealed to this runtime.
    pub secret_key: &'a str,
    /// A run on this runtime is working in the workstream's checkout now.
    pub busy: bool,
    pub on_progress: &'a (dyn Fn(&str) + Sync),
}

/// Prepare the checkout when the request carries one, then run the command in it.
pub async fn exec_with_checkout(request: &WorkspaceExec, ctx: &ExecContext<'_>, limit: Duration) -> WorkspaceExecResult {
    let Some(checkout) = request.checkout.as_ref() else { return exec_in_workspace(request, ctx.transport, limit).await };
    let id = &request.request_id;
    let refused = |state: ExecCheckout, detail: String| {
        let mut result = answer(id, false, detail, None, None);
        result.checkout = Some(state);
        result
    };
    if ctx.busy {
        return refused(ExecCheckout::Busy, "A run on this computer is working in this workstream's checkout; nothing was prepared or run.".into());
    }
    match crate::checkout::prepare(ctx.transport, &request.workstream_id, checkout, ctx.secret_key, ctx.on_progress).await {
        Ok(path) => {
            let mut result = exec_in(request, &path, limit).await;
            result.checkout = Some(ExecCheckout::Prepared);
            result
        }
        Err(refusal) => refused(refusal.state, refusal.detail),
    }
}

/// Run the request's command in `cwd`.
async fn exec_in(request: &WorkspaceExec, cwd: &std::path::Path, limit: Duration) -> WorkspaceExecResult {
    let id = &request.request_id;
    let capture = request.action == "capture";
    let dir = capture.then(|| {
        let mut suffix = [0u8; 6];
        let _ = getrandom::getrandom(&mut suffix);
        std::env::temp_dir().join(format!("autopilot-verify-{}", suffix.iter().map(|b| format!("{b:02x}")).collect::<String>()))
    });
    if let Some(dir) = dir.as_ref() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    let out = dir.as_ref().map(|dir| dir.join("screenshot.png"));
    let values = HashMap::from([
        ("out".to_owned(), out.as_ref().map(|path| path.display().to_string()).unwrap_or_default()),
        ("route".to_owned(), request.route.clone().unwrap_or_default()),
    ]);
    let argv = fill_command_placeholders(&split_command_line(&request.command), &values);
    let result = run(id, &argv, cwd, request.detached, limit, out.as_deref(), request.route.as_deref()).await;
    if let Some(dir) = dir {
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
    result
}

async fn run(
    id: &str,
    argv: &[String],
    cwd: &std::path::Path,
    detached: bool,
    limit: Duration,
    out: Option<&std::path::Path>,
    route: Option<&str>,
) -> WorkspaceExecResult {
    let Some((bin, args)) = argv.split_first() else { return answer(id, false, "The playbook command is empty.", None, None) };
    // Windows only adds `.exe` to a bare name; `pnpm` and `npm` are `.cmd` files there.
    let program: PathBuf = if cfg!(windows) && !bin.contains(['/', '\\']) {
        autopilot_worker_kit::binaries::which_all(bin, &[]).into_iter().next().unwrap_or_else(|| bin.into())
    } else {
        bin.into()
    };
    let mut command = tokio::process::Command::new(program);
    command.args(args).current_dir(cwd);
    if detached {
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        return match command.spawn() {
            Ok(child) => answer(id, true, format!("Started `{bin}` (pid {}) on this computer.", child.id().unwrap_or_default()), None, None),
            Err(err) => answer(id, false, format!("Could not start `{bin}`: {err}"), None, None),
        };
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return answer(id, false, format!("Could not start `{bin}`: {err}"), None, None),
    };
    let (mut stdout, mut stderr) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let collected = async {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let _ = tokio::join!(stdout.read_to_end(&mut a), stderr.read_to_end(&mut b));
        let mut text = String::from_utf8_lossy(&a).into_owned();
        text.push_str(&String::from_utf8_lossy(&b));
        text
    };
    let finished = tokio::time::timeout(limit, async { (collected.await, child.wait().await) }).await;
    let (output, code) = match finished {
        Ok((output, status)) => (tail(&output), status.ok().and_then(|s| s.code())),
        Err(_) => {
            let _ = child.start_kill();
            (String::new(), None)
        }
    };
    let ok = code == Some(0);
    let detail = match code {
        Some(0) => "Finished successfully.".to_owned(),
        None => "Stopped before it finished (time limit).".to_owned(),
        Some(code) => format!("Exited with status {code}."),
    };
    let Some(out) = out.filter(|_| ok) else { return answer(id, ok, detail, Some(output), None) };
    let Ok(png) = tokio::fs::read(out).await else {
        return answer(id, false, "The command finished but wrote no screenshot to {out}.", Some(output), None);
    };
    if let Some(why) = autopilot_platform::screenshot::refusal(&png) {
        return answer(id, false, format!("The screenshot was not attached: {why}"), Some(output), None);
    }
    if png.len() > MAX_SCREENSHOT_BYTES {
        return answer(id, false, "The screenshot is too large to attach.", Some(output), None);
    }
    let name = match route {
        Some(route) if !route.is_empty() => {
            let mut slug = String::new();
            for ch in route.chars() {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    slug.push(ch);
                } else if !slug.ends_with('-') {
                    slug.push('-');
                }
            }
            format!("{slug}.png")
        }
        _ => "screenshot.png".into(),
    };
    let screenshot = ExecScreenshot { name, mime_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(png) };
    answer(id, true, detail, Some(output), Some(screenshot))
}

/// Run a request with the standard time limit.
pub async fn handle(request: &WorkspaceExec, ctx: &ExecContext<'_>) -> WorkspaceExecResult {
    exec_with_checkout(request, ctx, RUN_LIMIT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(command: &str, action: &str, workspace: Option<String>) -> WorkspaceExec {
        WorkspaceExec {
            request_id: "q".into(),
            workstream_id: "ws_1".into(),
            action: action.into(),
            command: command.into(),
            workspace,
            route: Some("/settings".into()),
            detached: false,
            checkout: None,
        }
    }

    #[tokio::test]
    async fn a_command_runs_in_the_checkout_and_a_capture_returns_its_png() {
        let root = tempfile::tempdir().unwrap();
        let transport = GitTransport { data_dir: root.path().into(), control_base: String::new() };
        let missing = exec_in_workspace(&request("true", "test", None), &transport, RUN_LIMIT).await;
        assert!(!missing.ok && missing.detail.contains("no checkout"));

        let checkout = root.path().join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let workspace = Some(checkout.display().to_string());
        let failed = exec_in_workspace(&request("sh -c 'echo nope; exit 3'", "test", workspace.clone()), &transport, RUN_LIMIT).await;
        assert_eq!((failed.ok, failed.detail.as_str()), (false, "Exited with status 3."));
        assert_eq!(failed.output.as_deref(), Some("nope\n"));

        let captured = exec_in_workspace(&request("cp README {out}", "capture", workspace.clone()), &transport, RUN_LIMIT).await;
        assert!(!captured.ok, "no README to copy");
        std::fs::write(checkout.join("README"), "png bytes").unwrap();
        let captured = exec_in_workspace(&request("cp README {out}", "capture", workspace), &transport, RUN_LIMIT).await;
        assert!(captured.ok, "{}", captured.detail);
        let shot = captured.screenshot.unwrap();
        assert_eq!(shot.name, "-settings.png");
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(shot.data).unwrap(), b"png bytes");
    }

    #[tokio::test]
    async fn a_blank_capture_is_not_attached() {
        // A 1x1 PNG: one pixel is one colour, which is what a locked screen gives.
        const ONE_PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let root = tempfile::tempdir().unwrap();
        let transport = GitTransport { data_dir: root.path().into(), control_base: String::new() };
        let checkout = root.path().join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("blank.png"), base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL).unwrap()).unwrap();
        let captured = exec_in_workspace(&request("cp blank.png {out}", "capture", Some(checkout.display().to_string())), &transport, RUN_LIMIT).await;
        assert!(!captured.ok);
        assert!(captured.detail.starts_with("The screenshot was not attached: it is blank ("), "{}", captured.detail);
        assert!(captured.screenshot.is_none());
    }

    #[tokio::test]
    async fn a_checkout_is_prepared_before_the_command_runs_and_a_busy_one_is_left_alone() {
        use crate::workspace::testing::{commit, forge};
        use autopilot_contracts::worker::WorkspaceCheckout;
        use autopilot_contracts::worker_protocol::{LeaseGit, LeaseGitMirror};
        use autopilot_worker_kit::git::git;
        let root = tempfile::tempdir().unwrap();
        let (remote, _) = forge(root.path()).await;
        let elsewhere = root.path().join("elsewhere");
        git(root.path(), &["clone", "--quiet", &remote.display().to_string(), &elsewhere.display().to_string()]).await.unwrap();
        git(&elsewhere, &["checkout", "--quiet", "-b", "agent/w"]).await.unwrap();
        commit(&elsewhere, "marker.txt", "from the branch").await;
        git(&elsewhere, &["push", "--quiet", "origin", "agent/w"]).await.unwrap();
        let tip = git(&elsewhere, &["rev-parse", "HEAD"]).await.unwrap();

        let transport = GitTransport { data_dir: root.path().join("data"), control_base: String::new() };
        let mut asked = request("cat marker.txt", "test", None);
        asked.checkout = Some(WorkspaceCheckout {
            lease_id: "co_1".into(),
            ttl_ms: 60_000,
            base_branch: "main".into(),
            expected_head: Some(tip.clone()),
            git: LeaseGit::Mirror(LeaseGitMirror {
                mode: None,
                url: remote.display().to_string(),
                repo_id: "repo_1".into(),
                branch: "agent/w".into(),
                head_sha: tip,
                base_ref: Some("refs/heads/main".into()),
                push_ref: "refs/autopilot/verify/co_1".into(),
                token: "read-only".into(),
                forge: None,
                local_seed: None,
                keep: None,
            }),
        });
        let quiet = |_: &str| {};
        let busy = ExecContext { transport: &transport, secret_key: "", busy: true, on_progress: &quiet };
        let refused = exec_with_checkout(&asked, &busy, RUN_LIMIT).await;
        assert_eq!((refused.ok, refused.checkout), (false, Some(ExecCheckout::Busy)));
        assert!(!workstream_home(&transport, "ws_1").exists());

        let ctx = ExecContext { busy: false, ..busy };
        let ran = exec_with_checkout(&asked, &ctx, RUN_LIMIT).await;
        assert!(ran.ok, "{}", ran.detail);
        assert_eq!(ran.checkout, Some(ExecCheckout::Prepared));
        assert_eq!(ran.output.as_deref(), Some("from the branch"));

        // Afterwards this runtime has the checkout, and a request without one runs there.
        let again = exec_with_checkout(&request("cat marker.txt", "test", None), &ctx, RUN_LIMIT).await;
        assert_eq!((again.ok, again.checkout), (true, Some(ExecCheckout::Existing)));
    }
}
