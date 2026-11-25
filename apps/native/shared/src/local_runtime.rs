//! This computer's runtime, started by the app itself.
//!
//! The published app (`scripts/native-release.mjs`) ships the worker beside
//! its own executable, in `Autopilot.app/Contents/MacOS`. Opening that app
//! starts the worker against the control plane the app talks to, so the
//! computer takes work without a checkout or `pnpm dev`. The rules for when
//! and how are here; the engineering crate's `local_runtime` runs them.

use crate::api::Runtime;
use crate::bug_report::Here;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The worker's file name beside the app's executable.
pub const WORKER_BINARY: &str = "autopilot-worker";
/// `0` (or `false`, `off`, `no`) keeps the app from starting a runtime; `1`
/// (or `true`, `on`, `yes`) starts one even while another worker runs here.
pub const LOCAL_WORKER_ENV: &str = "AUTOPILOT_LOCAL_WORKER";

fn switch(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "0" | "false" | "off" | "no" => Some(false),
        "1" | "true" | "on" | "yes" => Some(true),
        _ => None,
    }
}

/// Whether [`LOCAL_WORKER_ENV`] asks for a runtime beside another worker.
pub fn forced(value: Option<&str>) -> bool {
    switch(value) == Some(true)
}
/// The token the worker presents, when it differs from the operator token.
pub const WORKER_TOKEN_ENV: &str = "AUTOPILOT_WORKER_TOKEN";
/// How often the app looks again while another worker runs on this computer.
pub const RECHECK: Duration = Duration::from_secs(30);
/// How long a stopping worker gets to release its runs before it is killed.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// The marker the login shell prints before its `PATH`, so whatever its
/// startup files print is skipped.
pub const PATH_MARKER: &str = "__AUTOPILOT_PATH__=";

/// Why the app does not start a runtime, or `None` when it does.
pub fn skip_reason(
    setting: Option<&str>,
    launched_by_script: bool,
    harness: bool,
) -> Option<&'static str> {
    if switch(setting) == Some(false) {
        return Some("AUTOPILOT_LOCAL_WORKER is off");
    }
    if launched_by_script {
        // `pnpm native` starts this checkout's stack, worker included.
        return Some("the launcher manages the worker");
    }
    if harness {
        // A screenshot or `--control` run is a development harness.
        return Some("a development harness run takes no work");
    }
    None
}

/// The worker shipped beside `executable`, the app's own program.
pub fn bundled_worker(executable: &Path) -> Option<PathBuf> {
    Some(executable.parent()?.join(WORKER_BINARY))
}

/// The worker's websocket on the control plane at `api`
/// (`http://host:3001` → `ws://host:3001/api/worker`).
pub fn control_url(api: &str) -> String {
    let api = api.trim().trim_end_matches('/');
    let rest = if let Some(rest) = api.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = api.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("ws://{api}")
    };
    format!("{rest}/api/worker")
}

/// How long a worker that runs here, but is offline on the app's control
/// plane, gets to connect before the app starts this computer's runtime.
pub const CONNECT_GRACE: Duration = Duration::from_secs(20);

/// Whether the control plane lists a runtime on this computer as online.
pub fn online_here(here: &Here, runtimes: &[Runtime]) -> bool {
    runtimes
        .iter()
        .any(|runtime| runtime.status == "online" && here.runs(runtime))
}

/// Whether another worker already serves this computer, so the app starts
/// none: one runs here (`running`) and the app's control plane lists this
/// computer online (`online_here`, `None` when it could not be asked). A
/// worker process alone is not enough: it may serve another control plane
/// (a checkout's `pnpm dev`) or be left behind without a connection.
pub fn another_worker_serves(running: bool, online_here: Option<bool>) -> bool {
    running && online_here != Some(false)
}

/// Whether `ps -axo comm=` lists a worker process.
pub fn worker_running(ps_comm: &str) -> bool {
    ps_comm.lines().any(|line| {
        Path::new(line.trim())
            .file_name()
            .is_some_and(|name| name == WORKER_BINARY)
    })
}

/// The command a login shell runs to print its `PATH` after [`PATH_MARKER`].
pub fn path_probe() -> String {
    format!("printf '%s%s' '{PATH_MARKER}' \"$PATH\"")
}

/// The `PATH` in a login shell's output from [`path_probe`].
pub fn parse_path_probe(output: &str) -> Option<String> {
    let (_, path) = output.rsplit_once(PATH_MARKER)?;
    let path = path.trim();
    (!path.is_empty()).then(|| path.to_owned())
}

/// The environment the worker starts with, on top of the app's own.
///
/// `lookup` reads the app's environment. `RUNTIME_ID` and the worker's data
/// directory are left to the worker (`rt_local`), so a computer that ran a
/// worker before keeps its identity and its approval.
pub fn worker_env(
    api: &str,
    api_token: Option<&str>,
    commit: Option<&str>,
    path: Option<&str>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if lookup("CONTROL_URL").is_none() {
        env.push(("CONTROL_URL".to_owned(), control_url(api)));
    }
    if lookup("RUNTIME_TOKEN").is_none() && lookup("RUNTIME_TOKEN_FILE").is_none() {
        let token = lookup(WORKER_TOKEN_ENV)
            .or_else(|| api_token.map(str::to_owned))
            .filter(|token| !token.trim().is_empty());
        if let Some(token) = token {
            env.push(("RUNTIME_TOKEN".to_owned(), token.trim().to_owned()));
        }
    }
    if let Some(commit) = commit.filter(|commit| !commit.is_empty()) {
        env.push(("AUTOPILOT_WORKER_COMMIT".to_owned(), commit.to_owned()));
    }
    if let Some(path) = path {
        env.push(("PATH".to_owned(), path.to_owned()));
    }
    env
}

/// How long to wait before starting the worker again after it stopped
/// `failures` times in a row: 2 s, doubling, at most a minute.
pub fn restart_delay(failures: u32) -> Duration {
    Duration::from_secs(
        2u64.saturating_mul(1 << failures.saturating_sub(1).min(5))
            .min(60),
    )
}

/// Ask `child` to stop (SIGTERM), so the worker releases its runs; where
/// there is no such signal it is killed.
pub fn terminate(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        if let Ok(pid) = libc::pid_t::try_from(child.id()) {
            // SAFETY: signals a child this process started and has not reaped.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    #[cfg(not(unix))]
    let _ = child.kill();
}

/// A run that lasted this long resets the failure count.
pub fn ran_long_enough(ran: Duration) -> bool {
    ran >= Duration::from_secs(60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_starts_a_runtime_unless_something_else_owns_it() {
        assert_eq!(skip_reason(None, false, false), None);
        assert_eq!(skip_reason(Some("1"), false, false), None);
        assert!(skip_reason(Some("0"), false, false).is_some());
        assert!(skip_reason(Some(" Off "), false, false).is_some());
        assert!(skip_reason(None, true, false).is_some());
        assert!(skip_reason(None, false, true).is_some());
        assert!(forced(Some("yes")));
        assert!(!forced(Some("0")));
        assert!(!forced(None));
    }

    #[test]
    fn the_worker_is_found_beside_the_app() {
        assert_eq!(
            bundled_worker(Path::new(
                "/Applications/Autopilot.app/Contents/MacOS/autopilot-engineering"
            )),
            Some(PathBuf::from(
                "/Applications/Autopilot.app/Contents/MacOS/autopilot-worker"
            ))
        );
    }

    #[test]
    fn the_control_url_is_the_apis_worker_socket() {
        assert_eq!(
            control_url("http://127.0.0.1:3001"),
            "ws://127.0.0.1:3001/api/worker"
        );
        assert_eq!(
            control_url("http://192.168.2.188:3011/"),
            "ws://192.168.2.188:3011/api/worker"
        );
        assert_eq!(
            control_url("https://autopilot.example/base"),
            "wss://autopilot.example/base/api/worker"
        );
    }

    #[test]
    fn a_running_worker_is_recognised_by_its_program_name() {
        let ps = "/sbin/launchd\n/Users/me/autopilot/target/debug/autopilot-worker\n";
        assert!(worker_running(ps));
        assert!(worker_running("autopilot-worker\n"));
        assert!(!worker_running(
            "/usr/bin/autopilot-worker-helper\n/bin/zsh\n"
        ));
        assert!(!worker_running(""));
    }

    #[test]
    fn a_running_worker_serves_this_computer_only_when_the_control_plane_sees_it() {
        assert!(another_worker_serves(true, Some(true)));
        assert!(
            !another_worker_serves(true, Some(false)),
            "a worker the app's control plane does not see serves something else"
        );
        assert!(
            another_worker_serves(true, None),
            "without an answer the running worker is trusted"
        );
        assert!(!another_worker_serves(false, Some(true)));
        assert!(!another_worker_serves(false, None));
    }

    #[test]
    fn this_computer_is_online_when_a_runtime_on_it_is() {
        let here = Here {
            machine_id: Some("mach_here".into()),
            host: Some("mbp".into()),
            name: "MacBook".into(),
        };
        let runtime = |id: &str, machine: Option<&str>, host: &str, status: &str| Runtime {
            id: id.into(),
            machine_id: machine.map(Into::into),
            host: Some(host.into()),
            status: status.into(),
            ..Default::default()
        };
        let offline_here = runtime("rt_local", Some("mach_here"), "mbp", "offline");
        let online_elsewhere = runtime("rt_studio", Some("mach_other"), "studio", "online");
        assert!(!online_here(
            &here,
            &[offline_here.clone(), online_elsewhere]
        ));
        let dev_worker_here = runtime("rt_mbp", Some("mach_here"), "mbp", "online");
        assert!(online_here(&here, &[offline_here, dev_worker_here]));
        let older_worker = runtime("rt_old", None, "MBP", "online");
        assert!(online_here(&here, &[older_worker]), "matched by host");
        assert!(!online_here(&here, &[]));
    }

    #[test]
    fn the_login_shells_path_is_read_after_its_greeting() {
        let output = format!("Welcome!\n{PATH_MARKER}/opt/homebrew/bin:/usr/bin");
        assert_eq!(
            parse_path_probe(&output).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin")
        );
        assert_eq!(parse_path_probe("no marker"), None);
        assert_eq!(parse_path_probe(PATH_MARKER), None);
        assert!(path_probe().contains(PATH_MARKER));
    }

    #[test]
    fn the_worker_gets_the_apis_socket_and_token_without_overriding_its_own() {
        let none = |_: &str| None;
        let env = worker_env("http://h:3011", Some("op"), Some("abc"), Some("/bin"), none);
        assert_eq!(
            env,
            vec![
                (
                    "CONTROL_URL".to_owned(),
                    "ws://h:3011/api/worker".to_owned()
                ),
                ("RUNTIME_TOKEN".to_owned(), "op".to_owned()),
                ("AUTOPILOT_WORKER_COMMIT".to_owned(), "abc".to_owned()),
                ("PATH".to_owned(), "/bin".to_owned()),
            ]
        );
        let worker_token = |key: &str| (key == WORKER_TOKEN_ENV).then(|| "wk".to_owned());
        let env = worker_env("http://h", Some("op"), None, None, worker_token);
        assert!(env.contains(&("RUNTIME_TOKEN".to_owned(), "wk".to_owned())));
        let own =
            |key: &str| matches!(key, "CONTROL_URL" | "RUNTIME_TOKEN").then(|| "set".to_owned());
        assert!(worker_env("http://h", Some("op"), Some(""), None, own).is_empty());
        assert!(worker_env("http://h", None, None, None, none)
            .iter()
            .all(|(key, _)| key != "RUNTIME_TOKEN"));
    }

    #[test]
    fn restarts_back_off_to_a_minute() {
        assert_eq!(restart_delay(0), Duration::from_secs(2));
        assert_eq!(restart_delay(1), Duration::from_secs(2));
        assert_eq!(restart_delay(2), Duration::from_secs(4));
        assert_eq!(restart_delay(10), Duration::from_secs(60));
        assert!(ran_long_enough(Duration::from_secs(90)));
        assert!(!ran_long_enough(Duration::from_secs(3)));
    }
}
