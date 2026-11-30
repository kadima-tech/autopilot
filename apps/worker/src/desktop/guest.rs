//! Commands inside a macOS guest, over SSH on the host-only network.
//!
//! The guest images Autopilot uses (Cirrus Labs' macOS images) sign in
//! `admin` automatically and accept the same password over SSH; the guest
//! is reachable only from this computer. The system `ssh` reads the
//! password from an askpass helper, so no key or credential is written into
//! the guest or the checkout.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};

/// The account the guest image signs in automatically.
pub const GUEST_USER: &str = "admin";
const GUEST_PASSWORD: &str = "admin";

/// The askpass helper that answers ssh's password prompt.
fn askpass() -> Result<&'static PathBuf> {
    static ASKPASS: OnceLock<PathBuf> = OnceLock::new();
    if let Some(path) = ASKPASS.get() {
        return Ok(path);
    }
    let dir = std::env::temp_dir().join(format!("autopilot-desktop-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("askpass");
    std::fs::write(&path, format!("#!/bin/sh\necho '{GUEST_PASSWORD}'\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(ASKPASS.get_or_init(|| path))
}

/// Run `script` through the guest's shell as the signed-in user.
pub async fn ssh(ip: &str, script: &str, timeout: Duration) -> Result<CommandOutput> {
    let askpass = askpass()?.display().to_string();
    let target = format!("{GUEST_USER}@{ip}");
    let args = [
        "-o", "StrictHostKeyChecking=no",
        "-o", "UserKnownHostsFile=/dev/null",
        "-o", "LogLevel=ERROR",
        "-o", "PubkeyAuthentication=no",
        "-o", "PreferredAuthentications=password,keyboard-interactive",
        "-o", "NumberOfPasswordPrompts=1",
        "-o", "ConnectTimeout=5",
        target.as_str(),
        script,
    ];
    let env = vec![
        ("SSH_ASKPASS".to_owned(), askpass),
        ("SSH_ASKPASS_REQUIRE".to_owned(), "force".to_owned()),
        ("DISPLAY".to_owned(), ":0".to_owned()),
    ];
    Ok(command::output("/usr/bin/ssh", &args, CommandOptions { env, timeout: Some(timeout), stdin: Some(b""), ..Default::default() }).await)
}

/// Wait until the guest answers over SSH and its desktop session is up.
pub async fn wait_ready(ip: &str, within: Duration) -> Result<()> {
    let deadline = Instant::now() + within;
    let mut last = String::from("no answer yet");
    while Instant::now() < deadline {
        match ssh(ip, "pgrep -x Dock >/dev/null && pgrep -x Finder >/dev/null && echo ready", Duration::from_secs(15)).await {
            Ok(out) if out.stdout.contains("ready") => return Ok(()),
            Ok(out) => {
                last = out.stderr.lines().rfind(|line| !line.trim().is_empty()).unwrap_or("the desktop session is still starting").trim().to_owned()
            }
            Err(err) => last = err.to_string(),
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    Err(anyhow!("the desktop did not finish starting within {} seconds ({last})", within.as_secs()))
}

/// Quote a string for the guest's POSIX shell.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// The guest script that copies `source` (a path in the shared checkout) out
/// of the share and opens it in the signed-in session. A bare executable is
/// wrapped in a minimal app bundle first, so it gets a window and a Dock icon
/// as the user would see it; `args` reach the app as its arguments.
pub fn open_script(source: &str, args: &[String]) -> Result<String> {
    let name = source.trim_end_matches('/').rsplit('/').next().filter(|name| !name.is_empty()).ok_or_else(|| anyhow!("name a file or app to open"))?;
    let mut script = String::from("set -e; mkdir -p \"$HOME/Applications\"; ");
    let target;
    if name.ends_with(".app") {
        target = format!("\"$HOME/Applications\"/{}", quote(name));
        script += &format!("rm -rf {target}; ditto {} {target}; ", quote(source));
    } else {
        let bundle = format!("{}.app", name.trim_end_matches(".sh"));
        target = format!("\"$HOME/Applications\"/{}", quote(&bundle));
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>dev.autopilot.desktop.{id}</string>\
             <key>CFBundleName</key><string>{name}</string><key>CFBundleExecutable</key><string>{name}</string><key>CFBundlePackageType</key><string>APPL</string>\
             <key>NSHighResolutionCapable</key><true/></dict></plist>",
            id = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase(),
        );
        script += &format!(
            "rm -rf {target}; mkdir -p {target}/Contents/MacOS; ditto {} {target}/Contents/MacOS/{}; chmod +x {target}/Contents/MacOS/{}; printf %s {} > {target}/Contents/Info.plist; codesign -s - --force {target} >/dev/null 2>&1 || true; ",
            quote(source),
            quote(name),
            quote(name),
            quote(&plist),
        );
    }
    script += &format!("xattr -dr com.apple.quarantine {target} 2>/dev/null || true; open -n {target}");
    if !args.is_empty() {
        script += " --args";
        for arg in args {
            script += " ";
            script += &quote(arg);
        }
    }
    script += "; echo opened";
    Ok(script)
}

/// What a guest command printed, capped for the agent.
pub fn command_output(out: &CommandOutput, limit: usize) -> String {
    let mut text = out.stdout.clone();
    if !out.stderr.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text += &out.stderr;
    }
    if text.len() > limit {
        let mut cut = text.len() - limit;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text = format!("… (first {cut} bytes cut)\n{}", &text[cut..]);
    }
    text
}

/// Refuse an `exec` the guest could not even start.
pub fn ensure_ran(out: &CommandOutput) -> Result<()> {
    if out.spawn_failed {
        bail!("could not run ssh on this computer: {}", out.stderr.trim());
    }
    if out.code == 255 && out.stdout.is_empty() {
        bail!("could not reach the desktop over SSH: {}", out.stderr.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_for_the_guest_shell() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn opens_an_app_bundle_as_it_is() {
        let script = open_script("/Volumes/My Shared Files/worktree/out/Autopilot.app", &[]).unwrap();
        assert!(script.contains("ditto '/Volumes/My Shared Files/worktree/out/Autopilot.app' \"$HOME/Applications\"/'Autopilot.app'"));
        assert!(script.contains("open -n \"$HOME/Applications\"/'Autopilot.app'; echo opened"));
    }

    #[test]
    fn wraps_a_bare_executable_in_a_bundle_and_passes_arguments() {
        let script = open_script("/Volumes/My Shared Files/worktree/target/debug/autopilot-engineering", &["--api".into(), "http://192.168.64.1:3001".into()]).unwrap();
        assert!(script.contains("'autopilot-engineering.app'/Contents/MacOS/'autopilot-engineering'"));
        assert!(script.contains("<key>CFBundleExecutable</key><string>autopilot-engineering</string>"));
        assert!(script.contains("--args '--api' 'http://192.168.64.1:3001'"));
        assert!(open_script("", &[]).is_err());
    }

    #[test]
    fn caps_long_output_from_the_end() {
        let out = CommandOutput { code: 0, stdout: "x".repeat(10) + "tail", stderr: String::new(), timed_out: false, spawn_failed: false };
        assert_eq!(command_output(&out, 4), "… (first 10 bytes cut)\ntail");
    }
}
