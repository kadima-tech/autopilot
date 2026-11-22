//! Updating the app itself: the build this app is, the newest dev build the
//! control plane reports (`GET /api/app-releases/dev`, from the GitHub
//! plugin's `app-releases.ts`), whether to offer it, and installing it: the
//! download is checked against its checksum, unpacked, checked for its bundle
//! id, build number and signature, and only then swapped in for the running
//! bundle, which is put back if the swap fails. Wording lives here; the
//! engineering crate's `updates.rs` only renders it and relaunches.
//!
//! The stack updater (`/api/updates`) updates a source checkout; this one
//! updates the bundle. They share the active-run guard: the control plane
//! answers the same refusal, and nothing installs while it stands.

use crate::api::{ApiClient, ApiResult};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const DEV_BUILDS_PATH: &str = "/api/app-releases/dev";
pub const BUNDLE_ID: &str = "tech.kadima.autopilot.native";

pub const MENU_ITEM: &str = "Check for Updates…";
pub const TITLE: &str = "Software Update";
pub const CHECKING: &str = "Checking for a newer dev build…";
pub const INSTALL: &str = "Install and Relaunch";
pub const INSTALLING: &str = "Installing…";
pub const LATER: &str = "Not Now";
pub const DONE: &str = "OK";
pub const KEPT: &str = "Nothing was changed; this build keeps running.";

/// The first automatic check waits for the window to settle, then repeats.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(20);
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// A whole build on a slow line.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// What this app is. A build CI published has a build number; a local
/// compile has none and is never offered an update over itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildInfo {
    pub version: String,
    pub build: u64,
    pub commit: String,
}

impl BuildInfo {
    /// From the values `scripts/native-release.mjs` compiles in
    /// (`AUTOPILOT_APP_VERSION`, `AUTOPILOT_APP_BUILD`, `AUTOPILOT_COMMIT`).
    pub fn from_env(version: Option<&str>, build: Option<&str>, commit: Option<&str>) -> Self {
        let clean = |value: Option<&str>| value.map(str::trim).unwrap_or_default().to_owned();
        Self {
            version: clean(version),
            build: build.and_then(|b| b.trim().parse().ok()).unwrap_or(0),
            commit: clean(commit),
        }
    }

    pub fn is_published(&self) -> bool {
        self.build > 0
    }

    /// The version bug reports carry: "0.1.42+42", or `local` (the crate's
    /// own version) for a local compile.
    pub fn report_version(&self, local: &str) -> String {
        if self.is_published() {
            format!("{}+{}", self.version, self.build)
        } else {
            local.to_owned()
        }
    }

    /// "Autopilot 0.1.42 (build 42 · abc1234)", or "a local build (abc1234)".
    pub fn label(&self) -> String {
        if self.is_published() {
            format!(
                "Autopilot {}",
                build_label(&self.version, self.build, &self.commit)
            )
        } else if self.commit.is_empty() {
            "a local build".to_owned()
        } else {
            format!("a local build ({})", short(&self.commit))
        }
    }
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

fn build_label(version: &str, build: u64, commit: &str) -> String {
    let version = if version.is_empty() {
        format!("build {build}")
    } else {
        version.to_owned()
    };
    if commit.is_empty() {
        format!("{version} (build {build})")
    } else {
        format!("{version} (build {build} · {})", short(commit))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Asset {
    pub id: u64,
    pub name: String,
    pub size: u64,
}

/// One published dev build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Release {
    pub tag: String,
    pub version: String,
    pub build: u64,
    pub commit: String,
    pub published_at: String,
    pub url: String,
    pub sha256: String,
    pub asset: Asset,
}

impl Release {
    pub fn label(&self) -> String {
        build_label(&self.version, self.build, &self.commit)
    }

    pub fn download_path(&self) -> String {
        format!("/api/app-releases/assets/{}", self.asset.id)
    }
}

/// `GET /api/app-releases/dev`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DevBuilds {
    pub release: Option<Release>,
    pub active_runs: u32,
    /// The stack updater's refusal while runs are active.
    pub blocked_reason: Option<String>,
}

pub fn fetch(client: &ApiClient) -> ApiResult<DevBuilds> {
    client.get_json(DEV_BUILDS_PATH)
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// Nothing newer than this build (or nothing published yet).
    UpToDate,
    /// This app was compiled locally, so there is nothing to install over.
    LocalBuild { newest: Option<Release> },
    /// A newer build; `blocked` is why it cannot install yet.
    Available {
        release: Release,
        blocked: Option<String>,
    },
}

pub fn assess(current: &BuildInfo, answer: DevBuilds) -> Check {
    if !current.is_published() {
        return Check::LocalBuild {
            newest: answer.release,
        };
    }
    match answer.release {
        Some(release) if release.build > current.build => Check::Available {
            release,
            blocked: answer
                .blocked_reason
                .filter(|reason| !reason.trim().is_empty()),
        },
        _ => Check::UpToDate,
    }
}

/// The dialog's sentence for a check.
pub fn summary(current: &BuildInfo, check: &Check) -> String {
    match check {
        Check::UpToDate => format!(
            "You're up to date. {} is the newest dev build.",
            current.label()
        ),
        Check::LocalBuild {
            newest: Some(newest),
        } => format!(
            "This is {}, so there is nothing to update in place. The newest dev build is {}; download it to switch to dev builds.",
            current.label(),
            newest.label()
        ),
        Check::LocalBuild { newest: None } => format!(
            "This is {}, so there is nothing to update in place, and no dev build is published yet.",
            current.label()
        ),
        Check::Available { release, .. } => format!(
            "Autopilot {} is available. You have {}.",
            release.label(),
            current.label().trim_start_matches("Autopilot ")
        ),
    }
}

/// A failed check or install, with the reassurance that nothing changed.
pub fn failure(reason: &str) -> String {
    format!("{}. {KEPT}", reason.trim().trim_end_matches('.'))
}

/// Whether the automatic check should open the dialog for `check`:
/// only for a newer build the user has not already turned down.
pub fn should_prompt(check: &Check, dismissed: Option<u64>) -> bool {
    matches!(check, Check::Available { release, .. } if Some(release.build) != dismissed)
}

/* ------------------------------------------------------------------ */
/* Installing                                                          */
/* ------------------------------------------------------------------ */

/// The `.app` the running executable is in (`…/X.app/Contents/MacOS/bin`).
pub fn bundle_of(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let is_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app";
    is_bundle.then(|| app.to_path_buf())
}

/// Hex SHA-256 of what passes through, so a download is checked as it lands.
struct Hashing<W> {
    inner: W,
    hasher: Sha256,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Download `release` to `dest` and check its size and checksum.
pub fn download(client: &ApiClient, release: &Release, dest: &Path) -> Result<(), String> {
    let file = fs::File::create(dest).map_err(|e| format!("Could not save the download: {e}"))?;
    let mut sink = Hashing {
        inner: io::BufWriter::new(file),
        hasher: Sha256::new(),
    };
    let written = client
        .download(&release.download_path(), DOWNLOAD_TIMEOUT, &mut sink)
        .map_err(|e| format!("The download failed: {e}"))?;
    sink.flush()
        .map_err(|e| format!("Could not save the download: {e}"))?;
    if release.asset.size > 0 && written != release.asset.size {
        return Err(format!(
            "The download was incomplete ({written} of {} bytes)",
            release.asset.size
        ));
    }
    let actual = format!("{:x}", sink.hasher.finalize());
    verify_checksum(&actual, &release.sha256)
}

pub fn verify_checksum(actual: &str, expected: &str) -> Result<(), String> {
    if !expected.is_empty() && actual.eq_ignore_ascii_case(expected.trim()) {
        Ok(())
    } else {
        Err(format!(
            "The download did not match its published checksum (expected {}, got {actual})",
            if expected.is_empty() { "one" } else { expected }
        ))
    }
}

fn tool(program: &str, args: &[&std::ffi::OsStr]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program} could not run: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(stderr.trim().lines().last().unwrap_or("failed").to_owned())
    }
}

fn plist_value(app: &Path, key: &str) -> Result<String, String> {
    let plist = app.join("Contents/Info.plist");
    tool(
        "plutil",
        &[
            "-extract".as_ref(),
            key.as_ref(),
            "raw".as_ref(),
            "-o".as_ref(),
            "-".as_ref(),
            plist.as_os_str(),
        ],
    )
    .map_err(|e| format!("The downloaded app has no {key}: {e}"))
}

/// The unpacked bundle is the one published: Autopilot's bundle id, the
/// build number the release names, and an intact signature.
pub fn check_bundle(app: &Path, release: &Release) -> Result<(), String> {
    if !app.join("Contents/Info.plist").is_file() {
        return Err("The download holds no Autopilot.app".to_owned());
    }
    let id = plist_value(app, "CFBundleIdentifier")?;
    if id != BUNDLE_ID {
        return Err(format!(
            "The downloaded app is not Autopilot (its bundle id is {id})"
        ));
    }
    let build = plist_value(app, "CFBundleVersion")?;
    if build != release.build.to_string() {
        return Err(format!(
            "The downloaded app is build {build}, not the published build {}",
            release.build
        ));
    }
    tool(
        "codesign",
        &[
            "--verify".as_ref(),
            "--deep".as_ref(),
            "--strict".as_ref(),
            app.as_os_str(),
        ],
    )
    .map_err(|e| format!("The downloaded app's signature does not verify: {e}"))?;
    Ok(())
}

fn sibling(app: &Path, suffix: &str) -> PathBuf {
    let name = app
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    app.with_file_name(format!(".{name}.{suffix}"))
}

/// Put `staged` (beside `current`, same volume) where `current` is. The old
/// bundle is moved aside first and moved back if the new one cannot take its
/// place, so `current` is always one whole bundle.
pub fn swap_bundle(current: &Path, staged: &Path) -> Result<(), String> {
    let backup = sibling(current, "previous");
    let _ = fs::remove_dir_all(&backup);
    fs::rename(current, &backup)
        .map_err(|e| format!("Could not move {} aside: {e}", current.display()))?;
    if let Err(error) = fs::rename(staged, current) {
        let restored = fs::rename(&backup, current);
        let _ = fs::remove_dir_all(staged);
        return Err(match restored {
            Ok(()) => format!("Could not put the new build in place: {error}"),
            Err(again) => format!(
                "Could not put the new build in place ({error}), and the previous build is at {} ({again})",
                backup.display()
            ),
        });
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

/// Download, verify and install `release` over the bundle at `current`.
/// `work` is a scratch directory (in Application Support); every failure
/// leaves `current` as it was and removes what was staged.
pub fn install(
    client: &ApiClient,
    release: &Release,
    current: &Path,
    work: &Path,
) -> Result<(), String> {
    let parent = current
        .parent()
        .filter(|_| current.join("Contents/Info.plist").is_file())
        .ok_or_else(|| format!("{} is not an app bundle to update", current.display()))?;
    let scratch = work.join(format!("build-{}", release.build));
    let _ = fs::remove_dir_all(&scratch);
    fs::create_dir_all(&scratch).map_err(|e| format!("Could not prepare the update: {e}"))?;
    let staged = sibling(current, "update");
    let result = (|| {
        let zip = scratch.join("Autopilot.zip");
        download(client, release, &zip)?;
        let unpacked = scratch.join("unpacked");
        tool(
            "ditto",
            &[
                "-x".as_ref(),
                "-k".as_ref(),
                zip.as_os_str(),
                unpacked.as_os_str(),
            ],
        )
        .map_err(|e| format!("Could not unpack the download: {e}"))?;
        let app = unpacked.join("Autopilot.app");
        check_bundle(&app, release)?;
        // Copied beside the running bundle, so the swap is two renames on one volume.
        let _ = fs::remove_dir_all(&staged);
        tool("ditto", &[app.as_os_str(), staged.as_os_str()]).map_err(|e| {
            format!(
                "Could not write the new build next to {}: {e}",
                parent.display()
            )
        })?;
        swap_bundle(current, &staged)
    })();
    let _ = fs::remove_dir_all(&staged);
    let _ = fs::remove_dir_all(&scratch);
    result
}

/// `/bin/sh -c <script>` that waits for `pid` to exit, then starts
/// `executable`: the new build opens only once this one has saved its state
/// and gone.
pub fn relaunch_script() -> &'static str {
    "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; shift; exec \"$@\""
}

/// Development harness (`--open-updates STATE`): a fixed running build and
/// what a check found, so the dialog can be captured before any build is
/// published. `None` for a state it does not know.
pub fn preview(state: &str) -> Option<(BuildInfo, Result<Check, String>)> {
    let current = BuildInfo {
        version: "0.1.42".into(),
        build: 42,
        commit: "3105ab8c0ffee".into(),
    };
    let newer = Release {
        tag: "dev-43".into(),
        version: "0.1.43".into(),
        build: 43,
        commit: "d27e2a9f00d".into(),
        published_at: "2026-11-22T09:30:00Z".into(),
        url: "https://github.com/kadima-tech/autopilot/releases/tag/dev-43".into(),
        sha256: "0".repeat(64),
        asset: Asset {
            id: 43,
            name: "Autopilot-0.1.43-macos-arm64.zip".into(),
            size: 48_000_000,
        },
    };
    let found = match state {
        "available" => Ok(Check::Available { release: newer, blocked: None }),
        "blocked" => Ok(Check::Available {
            release: newer,
            blocked: Some(
                "A run is active (1 queued, leased, or running). Wait for it to finish or cancel it before updating.".into(),
            ),
        }),
        "current" => Ok(Check::UpToDate),
        "failed" => Err(failure(
            "The download did not match its published checksum (expected 9f2c…, got 41ab…)",
        )),
        _ => return None,
    };
    Some((current, found))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn published(build: u64) -> BuildInfo {
        BuildInfo {
            version: format!("0.1.{build}"),
            build,
            commit: format!("abcdef{build:04}"),
        }
    }

    fn release(build: u64) -> Release {
        Release {
            tag: format!("dev-{build}"),
            version: format!("0.1.{build}"),
            build,
            commit: format!("1234567{build}"),
            sha256: "0".repeat(64),
            asset: Asset {
                id: 1000 + build,
                name: "Autopilot.zip".into(),
                size: 0,
            },
            ..Release::default()
        }
    }

    fn answer(build: Option<u64>, blocked: Option<&str>) -> DevBuilds {
        DevBuilds {
            release: build.map(release),
            active_runs: u32::from(blocked.is_some()),
            blocked_reason: blocked.map(str::to_owned),
        }
    }

    #[test]
    fn build_info_reads_what_the_release_compiled_in() {
        let info = BuildInfo::from_env(Some("0.1.42"), Some(" 42 "), Some("abc1234def"));
        assert_eq!(
            info,
            BuildInfo {
                version: "0.1.42".into(),
                build: 42,
                commit: "abc1234def".into()
            }
        );
        assert!(info.is_published());
        assert_eq!(info.label(), "Autopilot 0.1.42 (build 42 · abc1234)");
        assert_eq!(info.report_version("0.1.0"), "0.1.42+42");
        let local = BuildInfo::from_env(None, None, None);
        assert!(!local.is_published());
        assert_eq!(local.label(), "a local build");
        assert_eq!(local.report_version("0.1.0"), "0.1.0");
        assert_eq!(
            BuildInfo::from_env(None, Some("x"), Some("feedface99")).label(),
            "a local build (feedfac)"
        );
    }

    #[test]
    fn a_higher_build_number_is_newer_and_anything_else_is_up_to_date() {
        let current = published(42);
        assert_eq!(assess(&current, answer(Some(42), None)), Check::UpToDate);
        assert_eq!(
            assess(&current, answer(Some(41), None)),
            Check::UpToDate,
            "never a downgrade"
        );
        assert_eq!(assess(&current, answer(None, None)), Check::UpToDate);
        assert_eq!(
            assess(&current, answer(Some(43), None)),
            Check::Available {
                release: release(43),
                blocked: None
            }
        );
    }

    #[test]
    fn an_active_run_blocks_the_install_with_the_servers_reason() {
        let check = assess(
            &published(1),
            answer(
                Some(2),
                Some("A run is active (1 queued, leased, or running)."),
            ),
        );
        let Check::Available { blocked, .. } = check else {
            panic!("expected an update")
        };
        assert_eq!(
            blocked.as_deref(),
            Some("A run is active (1 queued, leased, or running).")
        );
        let blank = assess(&published(1), answer(Some(2), Some("  ")));
        assert!(matches!(blank, Check::Available { blocked: None, .. }));
    }

    #[test]
    fn a_local_build_is_never_offered_an_install() {
        let local = BuildInfo::default();
        assert_eq!(
            assess(&local, answer(Some(9), None)),
            Check::LocalBuild {
                newest: Some(release(9))
            }
        );
        assert!(!should_prompt(&assess(&local, answer(Some(9), None)), None));
    }

    #[test]
    fn the_automatic_check_prompts_once_per_build() {
        let check = assess(&published(1), answer(Some(5), None));
        assert!(should_prompt(&check, None));
        assert!(!should_prompt(&check, Some(5)), "turned down already");
        assert!(should_prompt(&check, Some(4)), "a newer build asks again");
        assert!(!should_prompt(&Check::UpToDate, None));
    }

    #[test]
    fn summaries_name_both_builds() {
        let current = published(42);
        assert_eq!(
            summary(&current, &Check::UpToDate),
            "You're up to date. Autopilot 0.1.42 (build 42 · abcdef0) is the newest dev build."
        );
        let available = assess(&current, answer(Some(43), None));
        assert_eq!(
            summary(&current, &available),
            "Autopilot 0.1.43 (build 43 · 1234567) is available. You have 0.1.42 (build 42 · abcdef0)."
        );
        assert!(
            summary(&BuildInfo::default(), &Check::LocalBuild { newest: None })
                .contains("no dev build")
        );
        assert_eq!(
            failure("The download failed: HTTP 502"),
            format!("The download failed: HTTP 502. {KEPT}")
        );
    }

    #[test]
    fn the_bundle_is_found_from_its_executable() {
        assert_eq!(
            bundle_of(Path::new(
                "/Applications/Autopilot.app/Contents/MacOS/autopilot-engineering"
            )),
            Some(PathBuf::from("/Applications/Autopilot.app"))
        );
        assert_eq!(
            bundle_of(Path::new("/repo/target/debug/autopilot-engineering")),
            None
        );
    }

    #[test]
    fn a_checksum_must_match() {
        assert!(verify_checksum("ABCD", "abcd").is_ok());
        assert!(verify_checksum("abcd", "abce")
            .unwrap_err()
            .contains("did not match"));
        assert!(
            verify_checksum("abcd", "").is_err(),
            "an unpublished checksum never passes"
        );
    }

    #[test]
    fn the_releases_answer_decodes() {
        let json = serde_json::json!({
            "release": {
                "tag": "dev-7", "version": "0.1.7", "build": 7, "commit": "c7",
                "publishedAt": "2026-11-22T10:00:00Z", "url": "https://x", "sha256": "ab",
                "asset": { "id": 1007, "name": "Autopilot-0.1.7-macos-arm64.zip", "size": 10 }
            },
            "activeRuns": 0,
            "blockedReason": null
        });
        let answer: DevBuilds = serde_json::from_value(json).unwrap();
        let release = answer.release.unwrap();
        assert_eq!(release.build, 7);
        assert_eq!(release.download_path(), "/api/app-releases/assets/1007");
    }

    /// A scratch directory for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "autopilot-app-update-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fake_app(at: &Path, build: u64) {
        fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
        fs::write(
            at.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
<key>CFBundleExecutable</key><string>autopilot-engineering</string>
<key>CFBundleVersion</key><string>{build}</string>
</dict></plist>
"#
            ),
        )
        .unwrap();
        fs::write(
            at.join("Contents/MacOS/autopilot-engineering"),
            "#!/bin/sh\n",
        )
        .unwrap();
    }

    #[test]
    fn a_swap_puts_the_new_bundle_in_place_and_leaves_nothing_behind() {
        let dir = scratch("swap");
        let (current, staged) = (dir.join("Autopilot.app"), dir.join(".Autopilot.app.update"));
        fake_app(&current, 1);
        fake_app(&staged, 2);
        swap_bundle(&current, &staged).unwrap();
        let plist = fs::read_to_string(current.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("<string>2</string>"));
        assert!(!staged.exists());
        assert!(!dir.join(".Autopilot.app.previous").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_swap_puts_the_old_bundle_back() {
        let dir = scratch("swap-fail");
        let current = dir.join("Autopilot.app");
        fake_app(&current, 1);
        let error = swap_bundle(&current, &dir.join("missing.app")).unwrap_err();
        assert!(
            error.contains("Could not put the new build in place"),
            "{error}"
        );
        let plist = fs::read_to_string(current.join("Contents/Info.plist")).unwrap();
        assert!(
            plist.contains("<string>1</string>"),
            "the old build is where it was"
        );
        assert!(!dir.join(".Autopilot.app.previous").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Serves `body` to every request, as the control plane streams a build.
    fn serve(body: Vec<u8>, status: &'static str) -> String {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let mut stream = stream;
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        format!("http://{address}")
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    #[cfg(target_os = "macos")]
    fn zipped_app(dir: &Path, build: u64) -> Vec<u8> {
        let app = dir.join("src/Autopilot.app");
        fake_app(&app, build);
        tool(
            "codesign",
            &[
                "--force".as_ref(),
                "--sign".as_ref(),
                "-".as_ref(),
                app.as_os_str(),
            ],
        )
        .unwrap();
        let zip = dir.join("build.zip");
        tool(
            "ditto",
            &[
                "-c".as_ref(),
                "-k".as_ref(),
                "--keepParent".as_ref(),
                app.as_os_str(),
                zip.as_os_str(),
            ],
        )
        .unwrap();
        fs::read(zip).unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn install_replaces_the_bundle_with_a_verified_build() {
        let dir = scratch("install");
        let bytes = zipped_app(&dir, 8);
        let mut published = release(8);
        published.sha256 = sha256_hex(&bytes);
        published.asset.size = bytes.len() as u64;
        let client = ApiClient::new(serve(bytes, "200 OK"));
        let current = dir.join("Applications/Autopilot.app");
        fake_app(&current, 7);
        install(&client, &published, &current, &dir.join("work")).unwrap();
        assert_eq!(plist_value(&current, "CFBundleVersion").unwrap(), "8");
        assert!(!dir.join("Applications/.Autopilot.app.update").exists());
        assert!(!dir.join("Applications/.Autopilot.app.previous").exists());
        assert!(!dir.join("work/build-8").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_download_that_fails_verification_leaves_the_running_build() {
        let dir = scratch("install-bad");
        let bytes = zipped_app(&dir, 8);
        let current = dir.join("Applications/Autopilot.app");
        fake_app(&current, 7);
        let client = ApiClient::new(serve(bytes.clone(), "200 OK"));

        // Wrong checksum.
        let mut tampered = release(8);
        tampered.sha256 = "f".repeat(64);
        let error = install(&client, &tampered, &current, &dir.join("work")).unwrap_err();
        assert!(
            error.contains("did not match its published checksum"),
            "{error}"
        );

        // The right bytes, but not the build the release names.
        let mut mislabeled = release(9);
        mislabeled.sha256 = sha256_hex(&bytes);
        let error = install(&client, &mislabeled, &current, &dir.join("work")).unwrap_err();
        assert!(
            error.contains("is build 8, not the published build 9"),
            "{error}"
        );

        assert_eq!(plist_value(&current, "CFBundleVersion").unwrap(), "7");
        assert!(!dir.join("Applications/.Autopilot.app.update").exists());
        assert!(!dir.join("work/build-8").exists());
        assert!(!dir.join("work/build-9").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_download_says_why() {
        let dir = scratch("install-refused");
        let current = dir.join("Autopilot.app");
        fake_app(&current, 7);
        let client = ApiClient::new(serve(
            br#"{"ok":false,"error":"GitHub answered 404"}"#.to_vec(),
            "502 Bad Gateway",
        ));
        let error = install(&client, &release(8), &current, &dir.join("work")).unwrap_err();
        assert!(
            error.starts_with("The download failed: HTTP 502: GitHub answered 404"),
            "{error}"
        );
        assert!(current.join("Contents/Info.plist").is_file());
        let _ = fs::remove_dir_all(&dir);
    }
}
