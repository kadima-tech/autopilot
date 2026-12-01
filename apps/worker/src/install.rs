//! Installing on this machine at the control plane's request: a harness CLI
//! from npm or its vendor's installer script, or NVIDIA OpenShell through its
//! official installer. Never a side effect of a run or a probe; someone
//! pressed a button.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use autopilot_contracts::harness::HarnessStatus;
use autopilot_contracts::harnesses::harness_catalog;
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::openshell::detect_openshell;
use autopilot_worker_kit::paths::{join_path_list, split_path_list};
use tokio::io::AsyncReadExt;

/// npm can take a while on a cold cache; the control plane waits 10 minutes.
const HARNESS_INSTALL_TIMEOUT: Duration = Duration::from_secs(9 * 60);
pub const OPENSHELL_INSTALL_SCRIPT_URL: &str = "https://raw.githubusercontent.com/NVIDIA/OpenShell/main/install.sh";
const OPENSHELL_INSTALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const MAX_OUTPUT: usize = 64 * 1024;
const MAX_DETAIL: usize = 2_000;

pub struct Outcome {
    pub ok: bool,
    pub detail: String,
}

fn outcome(ok: bool, detail: impl Into<String>) -> Outcome {
    Outcome { ok, detail: detail.into() }
}

/// Install one harness CLI: with the npm on this machine's PATH when it has
/// an npm package, else with its vendor's installer script; a harness with
/// neither is refused with its install page.
pub async fn install_harness(harness_id: &str) -> Outcome {
    let Some(spec) = harness_catalog().into_iter().find(|spec| spec.id == harness_id) else {
        return outcome(false, format!("Unknown harness \"{harness_id}\"."));
    };
    let Some(package) = spec.npm_package.clone().filter(|p| !p.is_empty()) else {
        return match spec.install_script.clone().filter(|url| !url.is_empty()) {
            Some(url) => install_harness_script(&spec, &url).await,
            None => outcome(false, format!("{} can't be installed from here; install it from {}.", spec.name, spec.homepage)),
        };
    };
    let npm = which_all("npm", &[]).into_iter().next().map(|path| path.display().to_string()).unwrap_or_else(|| "npm".into());
    let out = command::output(
        &npm,
        &["install", "-g", "--no-fund", "--no-audit", package.as_str()],
        CommandOptions { timeout: Some(HARNESS_INSTALL_TIMEOUT), ..Default::default() },
    )
    .await;
    if out.ok() {
        return outcome(true, format!("Installed {} ({package}).", spec.name));
    }
    let lines: Vec<&str> = out.stderr.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect();
    let reason = lines[lines.len().saturating_sub(3)..].join(" ");
    let reason = if reason.is_empty() { format!("npm exited with {}", out.code) } else { reason };
    let lower = reason.to_lowercase();
    let hint = if lower.contains("eacces") || lower.contains("permission denied") {
        " npm can't write its global folder on this machine; install it there by hand or fix npm's prefix."
    } else {
        ""
    };
    outcome(false, format!("Installing {} failed: {}{hint}", spec.name, autopilot_contracts::js::truncate(&reason, 400)))
}

/// OpenShell publishes Linux (amd64/arm64) and Apple Silicon macOS builds;
/// anything else is refused up front with an exact reason.
pub fn openshell_platform_support(os: &str, arch: &str) -> Outcome {
    match os {
        "macos" if arch == "aarch64" => outcome(true, "macOS on Apple Silicon"),
        "macos" => outcome(
            false,
            "NVIDIA OpenShell publishes no Intel macOS build. Use a Linux host or an Apple Silicon Mac, or point this runtime at a remote OpenShell gateway.",
        ),
        "linux" if matches!(arch, "x86_64" | "aarch64") => outcome(true, format!("Linux {arch}")),
        "linux" => outcome(false, format!("NVIDIA OpenShell publishes no Linux build for {arch}. Use an amd64 or arm64 host.")),
        other => outcome(
            false,
            autopilot_contracts::computers::platform_limit_reason(other, "openshell").unwrap_or_else(|| {
                format!("NVIDIA OpenShell is not supported on {other}. Install it on a Linux or Apple Silicon runtime, or point this runtime at a remote OpenShell gateway.")
            }),
        ),
    }
}

/// The installer gets the user's environment and toolchain only: passing the
/// runtime's whole environment would hand API keys to a downloaded script.
pub fn sanitize_install_env(env: impl IntoIterator<Item = (String, String)>) -> BTreeMap<String, String> {
    const EXACT: [&str; 35] = [
        "HOME", "PATH", "SHELL", "USER", "LOGNAME", "TMPDIR", "TMP", "TEMP", "LANG", "LANGUAGE", "TERM", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
        "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR", "OPENSHELL_VERSION", "OPENSHELL_INSTALL_METHOD", "OPENSHELL_ACK_BREAKING_UPGRADE",
        "OPENSHELL_INSTALL_GATEWAY_TIMEOUT", "OPENSHELL_INSTALL_DOCKER_TIMEOUT", "OPENSHELL_TELEMETRY_ENABLED", "HTTP_PROXY", "HTTPS_PROXY",
        "ALL_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "all_proxy", "no_proxy", "CURL_CA_BUNDLE", "SSL_CERT_FILE", "SSL_CERT_DIR", "LC_ALL",
        "LC_CTYPE",
    ];
    let mut safe: BTreeMap<String, String> = env.into_iter().filter(|(key, _)| EXACT.contains(&key.as_str()) || key.starts_with("LC_")).collect();
    safe.insert("CI".into(), "1".into());
    safe.insert("NO_COLOR".into(), "1".into());
    // A credential prompt must never hang an install on a headless host.
    safe.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    // Finder-launched apps get a minimal PATH; the installer needs Homebrew.
    let home = safe.get("HOME").cloned().unwrap_or_default();
    let mut dirs: Vec<String> = ["/opt/homebrew/bin", "/usr/local/bin", "/snap/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].iter().map(|s| (*s).to_owned()).collect();
    if !home.is_empty() {
        dirs.push(format!("{home}/.local/bin"));
        dirs.push(format!("{home}/.cargo/bin"));
    }
    let inherited = safe.get("PATH").cloned().unwrap_or_default();
    dirs.extend(split_path_list(&inherited).map(str::to_owned));
    safe.insert("PATH".into(), join_path_list(dirs));
    safe
}

fn tail(text: &str) -> String {
    let lines: Vec<String> = autopilot_worker_kit::models::strip_ansi(text).split('\n').map(|l| l.trim_end().to_owned()).filter(|l| !l.is_empty()).collect();
    let joined = lines[lines.len().saturating_sub(8)..].join("\n");
    let start = joined.len().saturating_sub(MAX_DETAIL);
    let start = (start..=joined.len()).find(|i| joined.is_char_boundary(*i)).unwrap_or(joined.len());
    joined[start..].to_owned()
}

/// Run the installer in its own process group, so a timeout does not leave
/// `brew` or `apt` running behind it.
async fn run_installer(script: &PathBuf, env: &BTreeMap<String, String>, limit: Duration) -> std::io::Result<(i32, String, bool)> {
    // A `#!/bin/bash` installer uses bash features; anything else runs in sh.
    let first_line = std::fs::read_to_string(script).ok().and_then(|text| text.lines().next().map(str::to_owned)).unwrap_or_default();
    let shell = if first_line.contains("bash") { "bash" } else { "sh" };
    let mut command = tokio::process::Command::new(shell);
    command.arg(script).current_dir(script.parent().unwrap_or(script)).env_clear().envs(env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn()?;
    let (mut stdout, mut stderr) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let collect = async {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let _ = tokio::join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err));
        let mut text = String::from_utf8_lossy(&out).into_owned();
        text.push_str(&String::from_utf8_lossy(&err));
        text
    };
    match tokio::time::timeout(limit, async { (collect.await, child.wait().await) }).await {
        Ok((output, status)) => {
            let output = if output.len() > MAX_OUTPUT { output[output.len() - MAX_OUTPUT..].to_owned() } else { output };
            Ok((status?.code().unwrap_or(1), output, false))
        }
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = child.id() {
                // SAFETY: signalling the process group this function started.
                unsafe {
                    libc::kill(-(pid as libc::pid_t), libc::SIGTERM);
                }
            }
            let _ = child.start_kill();
            Ok((1, String::new(), true))
        }
    }
}

/// Download a vendor's installer script with curl (which honours the proxy
/// environment), write it to a private file so a truncated download is
/// rejected before a shell sees it, and run it with the user's environment
/// only. `Err` carries the failure as the result to report.
async fn run_install_script(name: &str, url: &str, limit: Duration) -> Result<(), Outcome> {
    let env = sanitize_install_env(std::env::vars());
    // -q: ignore ~/.curlrc so a local config cannot change what is fetched.
    let download = command::output(
        "curl",
        &["-q", "-fLsS", "--retry", "2", "--max-time", "60", url],
        CommandOptions { full_env: Some(&env), timeout: Some(Duration::from_secs(90)), ..Default::default() },
    )
    .await;
    if !download.ok() {
        let detail = if download.stderr.trim().is_empty() { format!("curl exited with {}", download.code) } else { download.stderr.trim().to_owned() };
        return Err(outcome(false, format!("Could not download the {name} installer from {url}: {detail}")));
    }
    if !download.stdout.starts_with("#!") {
        return Err(outcome(false, format!("The {name} installer at {url} did not look like a shell script.")));
    }
    let mut suffix = [0u8; 6];
    let _ = getrandom::getrandom(&mut suffix);
    let dir = std::env::temp_dir().join(format!("autopilot-install-{}", suffix.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    let result = async {
        tokio::fs::create_dir_all(&dir).await?;
        let script = dir.join("install.sh");
        tokio::fs::write(&script, &download.stdout).await?;
        run_installer(&script, &env, limit).await
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let (code, output, timed_out) = result.map_err(|err| outcome(false, err.to_string()))?;
    if timed_out {
        let detail = tail(&output);
        return Err(outcome(
            false,
            format!(
                "The {name} installer did not finish within {} minutes. {}",
                limit.as_secs() / 60,
                if detail.is_empty() { "It was stopped; rerun the install to try again.".into() } else { detail }
            ),
        ));
    }
    if code != 0 {
        let detail = tail(&output);
        return Err(outcome(false, format!("The {name} installer exited with code {code}. {}", if detail.is_empty() { "It produced no output.".into() } else { detail })));
    }
    Ok(())
}

/// Install a harness CLI with its vendor's installer script, then check that
/// detection finds it where the harness declares it (`extraPaths` or PATH).
async fn install_harness_script(spec: &autopilot_contracts::harnesses::HarnessSpec, url: &str) -> Outcome {
    if let Err(failed) = run_install_script(&spec.name, url, HARNESS_INSTALL_TIMEOUT).await {
        return failed;
    }
    let detected = crate::detect::detect_harnesses(true).await.into_iter().find(|harness| harness.id == spec.id);
    match detected {
        Some(harness) if harness.installed && harness.status == HarnessStatus::Ready => {
            outcome(true, format!("Installed {}{}.", spec.name, harness.version.map(|v| format!(" v{v}")).unwrap_or_default()))
        }
        Some(harness) if harness.installed => outcome(false, format!("The {} installer finished, but it does not start: {}", spec.name, harness.detail)),
        _ => outcome(false, format!("The {} installer finished, but {} is not where the worker looks for it.", spec.name, spec.binaries.join(", "))),
    }
}

/// Install OpenShell with its official installer: downloaded with curl
/// (which honours the proxy environment), written to a file and run
/// separately so a truncated download is rejected before `sh` sees it.
pub async fn install_openshell() -> Outcome {
    let support = openshell_platform_support(std::env::consts::OS, std::env::consts::ARCH);
    if !support.ok {
        return support;
    }
    let version = |v: &Option<String>| v.as_ref().map(|v| format!("v{v} ")).unwrap_or_default();
    let current = detect_openshell(true).await;
    if current.status == HarnessStatus::Ready {
        return outcome(true, format!("OpenShell {}is already installed and its gateway is reachable.", version(&current.version)));
    }
    if let Err(failed) = run_install_script("OpenShell", OPENSHELL_INSTALL_SCRIPT_URL, OPENSHELL_INSTALL_TIMEOUT).await {
        return failed;
    }
    let detected = detect_openshell(true).await;
    if detected.status == HarnessStatus::Ready {
        return outcome(true, format!("OpenShell {}is installed and its gateway is reachable.", version(&detected.version)));
    }
    let status = serde_json::to_value(detected.status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
    outcome(false, format!("The installer finished, but OpenShell is still {status}: {}", detected.detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_published_platforms_are_offered() {
        assert!(openshell_platform_support("macos", "aarch64").ok);
        assert!(!openshell_platform_support("macos", "x86_64").ok);
        assert!(openshell_platform_support("linux", "x86_64").ok);
        let windows = openshell_platform_support("windows", "x86_64");
        assert!(!windows.ok);
        assert!(windows.detail.contains("no Windows build"), "{}", windows.detail);
    }

    #[test]
    fn the_installer_never_sees_a_credential() {
        let env = sanitize_install_env([
            ("HOME".to_owned(), "/home/me".to_owned()),
            ("PATH".to_owned(), join_path_list(["/usr/bin", "/custom"])),
            ("ANTHROPIC_API_KEY".to_owned(), "sk".to_owned()),
            ("LC_TIME".to_owned(), "C".to_owned()),
        ]);
        assert!(!env.contains_key("ANTHROPIC_API_KEY"));
        assert_eq!(env["LC_TIME"], "C");
        let path: Vec<&str> = split_path_list(&env["PATH"]).collect();
        assert_eq!((path[0], path[path.len() - 1]), ("/opt/homebrew/bin", "/custom"));
        assert_eq!(env["GIT_TERMINAL_PROMPT"], "0");
    }
}
