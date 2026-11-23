//! The GitHub CLI for a run that is signed in to GitHub.
//!
//! The run rules tell a GitHub project's run to use `gh` (`docs/github-access.md`),
//! and the run holds `GH_TOKEN` for it. A worker machine without `gh` makes
//! that rule unusable: the agent either gives up ("this run isn't allowed to
//! contact GitHub") or downloads it with commands that each wait for an
//! approval. So when a run holds `GH_TOKEN` and no `gh` is on its PATH, the
//! worker puts the official release into the repository's toolchain home
//! (`AUTOPILOT_TOOLCHAIN_HOME/bin`, already on the run's PATH), where the
//! repository's later runs find it.
//!
//! The release is pinned and its archive checked against the SHA-256 recorded
//! here, so nothing unverified is ever run. The download is public: no
//! credential is sent. Any failure leaves the run as it was, with a progress
//! line saying why; the run rules' "Missing tools" paragraph still applies.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::binaries::{executable_names, is_executable};
use crate::command::{self, CommandOptions};
use crate::paths::split_path_list;

/// The variable `gh` reads its token from; a run that holds it is signed in to GitHub.
pub const GH_TOKEN_ENV: &str = "GH_TOKEN";

const GH_VERSION: &str = "2.105.0";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(60);

/// One release archive: its file name and the SHA-256 published with the release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhRelease {
    pub url: String,
    pub sha256: String,
}

/// `(os, arch, archive suffix, sha256)` from `gh_<version>_checksums.txt`.
const ARCHIVES: [(&str, &str, &str, &str); 6] = [
    ("macos", "aarch64", "macOS_arm64.zip", "2a5d03103ae444927383b93d9ffd65579a26e2eb900ce1cf11f55258d5319ded"),
    ("macos", "x86_64", "macOS_amd64.zip", "23602cbccbbdc6285a8520745b714cb927ce2ca621779373c2a20cd8e33fda66"),
    ("linux", "aarch64", "linux_arm64.tar.gz", "b1278c75107423d818f1937fd92cafc9e5e9b606631568f68d7fb816f5885a02"),
    ("linux", "x86_64", "linux_amd64.tar.gz", "79e7ab5db738c48777b696e374f8b428f0647debfb424f44d2f426370407fe2f"),
    ("windows", "aarch64", "windows_arm64.zip", "5282a09c7757210c6e2dfb11a56b11e14e646df9b3b6a49f155465f5f881c3b7"),
    ("windows", "x86_64", "windows_amd64.zip", "8813a72c899900afaa10e3fec8fbc64b908c89dbfe837e95ed2fa500fc140627"),
];

/// The pinned release archive for a platform (`std::env::consts` names), if there is one.
pub fn gh_release(os: &str, arch: &str) -> Option<GhRelease> {
    ARCHIVES.iter().find(|(o, a, _, _)| *o == os && *a == arch).map(|(_, _, suffix, sha256)| GhRelease {
        url: format!("https://github.com/cli/cli/releases/download/v{GH_VERSION}/gh_{GH_VERSION}_{suffix}"),
        sha256: (*sha256).to_owned(),
    })
}

/// The `gh` file name on this platform.
fn gh_file() -> &'static str {
    if cfg!(windows) {
        "gh.exe"
    } else {
        "gh"
    }
}

/// Whether a run with this environment needs `gh` provided: it holds a
/// GitHub token and no directory on `path` has a `gh` it could run.
pub fn needs_gh(token: Option<&str>, path: &str) -> bool {
    if token.is_none_or(|token| token.trim().is_empty()) {
        return false;
    }
    let names = executable_names("gh", cfg!(windows), std::env::var("PATHEXT").ok().as_deref());
    !split_path_list(path).filter(|dir| !dir.is_empty()).any(|dir| names.iter().any(|name| is_executable(&Path::new(dir).join(name))))
}

/// Whether `data` is the archive the release published.
fn verified(data: &[u8], sha256: &str) -> bool {
    let digest: String = Sha256::digest(data).iter().map(|byte| format!("{byte:02x}")).collect();
    digest.eq_ignore_ascii_case(sha256)
}

/// The `gh` executable inside an unpacked release (`gh_<v>_<platform>/bin/gh`, or `bin/gh.exe`).
fn find_gh(dir: &Path, depth: usize) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        } else if path.file_name().is_some_and(|name| name == gh_file()) && dir.file_name().is_some_and(|name| name == "bin") {
            return Some(path);
        }
    }
    if depth == 0 {
        return None;
    }
    dirs.into_iter().find_map(|sub| find_gh(&sub, depth - 1))
}

/// Download `release`, check it and put its `gh` in `bin`. The file appears
/// under its final name only once complete, so a concurrent run never starts
/// half a binary.
pub async fn install_gh(release: &GhRelease, bin: &Path) -> anyhow::Result<PathBuf> {
    let response = crate::http::client().get(&release.url).timeout(DOWNLOAD_TIMEOUT).send().await?.error_for_status()?;
    let data = response.bytes().await?;
    anyhow::ensure!(verified(&data, &release.sha256), "the download did not match the release's published SHA-256, so it was not used");
    tokio::fs::create_dir_all(bin).await?;
    let staging = bin.join(format!(".gh-install-{}-{}", std::process::id(), random_suffix()));
    tokio::fs::create_dir_all(&staging).await?;
    let result = unpack(&data, &release.url, &staging, bin).await;
    let _ = tokio::fs::remove_dir_all(&staging).await;
    result
}

async fn unpack(data: &[u8], url: &str, staging: &Path, bin: &Path) -> anyhow::Result<PathBuf> {
    let archive = staging.join(url.rsplit('/').next().unwrap_or("gh-archive"));
    tokio::fs::write(&archive, data).await?;
    let unpacked = staging.join("unpacked");
    tokio::fs::create_dir_all(&unpacked).await?;
    // bsdtar (macOS, Windows 10+) reads zip as well as tar.gz; GNU tar gets the Linux tar.gz.
    let out = command::output(
        "tar",
        &["-xf", &archive.display().to_string(), "-C", &unpacked.display().to_string()],
        CommandOptions { timeout: Some(EXTRACT_TIMEOUT), ..Default::default() },
    )
    .await;
    anyhow::ensure!(out.ok(), "tar could not unpack it: {}", out.stderr.trim());
    let found = find_gh(&unpacked, 3).ok_or_else(|| anyhow::anyhow!("the release has no bin/{}", gh_file()))?;
    let staged = staging.join(gh_file());
    tokio::fs::rename(&found, &staged).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).await?;
    }
    let target = bin.join(gh_file());
    tokio::fs::rename(&staged, &target).await?;
    Ok(target)
}

fn random_suffix() -> String {
    let mut bytes = [0u8; 4];
    let _ = getrandom::getrandom(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Provide `gh` in `bin` when the run needs it; what the run's activity should
/// say about it, or nothing when there was nothing to do.
pub async fn provide_gh(token: Option<&str>, path: &str, bin: &Path) -> Option<String> {
    if !needs_gh(token, path) {
        return None;
    }
    let Some(release) = gh_release(std::env::consts::OS, std::env::consts::ARCH) else {
        return Some(format!(
            "GitHub CLI: none on this machine and no release for {}/{}; the run can still use git and the GitHub API.",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    };
    Some(match install_gh(&release, bin).await {
        Ok(_) => format!("GitHub CLI {GH_VERSION} installed into the project's toolchain folder; this machine had none."),
        Err(err) => format!("GitHub CLI: none on this machine and it could not be installed ({err:#})."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_platform_has_a_pinned_checked_release() {
        for (os, arch) in [("macos", "aarch64"), ("macos", "x86_64"), ("linux", "aarch64"), ("linux", "x86_64"), ("windows", "aarch64"), ("windows", "x86_64")] {
            let release = gh_release(os, arch).unwrap_or_else(|| panic!("{os}/{arch}"));
            assert!(release.url.starts_with("https://github.com/cli/cli/releases/download/v"), "{}", release.url);
            assert_eq!(release.sha256.len(), 64);
        }
        assert_eq!(gh_release("freebsd", "x86_64"), None);
    }

    #[test]
    fn gh_is_provided_only_to_a_signed_in_run_without_one() {
        let empty = tempfile::tempdir().unwrap();
        let with_gh = tempfile::tempdir().unwrap();
        let gh = with_gh.path().join(gh_file());
        std::fs::write(&gh, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let none = empty.path().display().to_string();
        let some = crate::paths::join_path_list([none.clone(), with_gh.path().display().to_string()]);
        assert!(needs_gh(Some("gho_x"), &none));
        assert!(!needs_gh(Some("gho_x"), &some), "a gh on PATH is used as it is");
        assert!(!needs_gh(None, &none), "a run without a GitHub token gets nothing");
        assert!(!needs_gh(Some("  "), &none));
    }

    #[test]
    fn only_the_published_archive_is_accepted() {
        let digest: String = Sha256::digest(b"archive").iter().map(|byte| format!("{byte:02x}")).collect();
        assert!(verified(b"archive", &digest));
        assert!(!verified(b"tampered", &digest));
    }

    /// Serve `body` once over HTTP and return the URL.
    fn serve_once(body: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/gh_test_platform.tar.gz", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&body);
        });
        (url, server)
    }

    /// A release-shaped archive: `gh_test/bin/gh` plus a licence beside it.
    fn release_archive() -> Vec<u8> {
        let src = tempfile::tempdir().unwrap();
        let bin = src.path().join("gh_test").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(gh_file()), "#!/bin/sh\necho gh test\n").unwrap();
        std::fs::write(src.path().join("gh_test").join("LICENSE"), "MIT").unwrap();
        let archive = src.path().join("out.tar.gz");
        let status = std::process::Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(src.path()).arg("gh_test").status().unwrap();
        assert!(status.success());
        std::fs::read(archive).unwrap()
    }

    #[tokio::test]
    async fn a_verified_release_puts_gh_in_the_toolchain_bin() {
        let body = release_archive();
        let sha256: String = Sha256::digest(&body).iter().map(|byte| format!("{byte:02x}")).collect();
        let (url, server) = serve_once(body);
        let toolchain = tempfile::tempdir().unwrap();
        let bin = toolchain.path().join("bin");
        let installed = install_gh(&GhRelease { url, sha256 }, &bin).await.unwrap();
        server.join().unwrap();
        assert_eq!(installed, bin.join(gh_file()));
        assert!(is_executable(&installed));
        let left: Vec<_> = std::fs::read_dir(&bin).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(left, [std::ffi::OsString::from(gh_file())], "the staging folder is removed");
        assert!(!needs_gh(Some("gho_x"), &bin.display().to_string()), "the next run finds it");
    }

    /// Downloads from GitHub: run with `--ignored` after changing `GH_VERSION` or a checksum.
    #[tokio::test]
    #[ignore]
    async fn the_pinned_release_for_this_platform_installs_and_runs() {
        let release = gh_release(std::env::consts::OS, std::env::consts::ARCH).expect("a release for this platform");
        let toolchain = tempfile::tempdir().unwrap();
        let installed = install_gh(&release, &toolchain.path().join("bin")).await.unwrap();
        let out = command::output(&installed.display().to_string(), &["--version"], CommandOptions::default()).await;
        assert!(out.stdout.contains(&format!("gh version {GH_VERSION}")), "{}{}", out.stdout, out.stderr);
    }

    #[tokio::test]
    async fn a_download_that_does_not_match_is_never_unpacked() {
        let (url, server) = serve_once(release_archive());
        let toolchain = tempfile::tempdir().unwrap();
        let bin = toolchain.path().join("bin");
        let err = install_gh(&GhRelease { url, sha256: "0".repeat(64) }, &bin).await.unwrap_err();
        server.join().unwrap();
        assert!(err.to_string().contains("did not match the release's published SHA-256"), "{err}");
        assert!(!bin.join(gh_file()).exists());
    }
}
