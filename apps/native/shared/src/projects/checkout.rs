//! A checkout on this computer: telling a folder from a remote URL, reading
//! what git knows about it, and pushing it to a new remote. Everything here
//! runs `git` on the machine that has the folder; the control plane is only
//! ever told the remote and where the folder is.
//!
//! The git calls block, so callers run them off the UI thread.

use autopilot_contracts::git_access::{forge_git_access_env, repository_name_from_remote};
pub use autopilot_contracts::git_access::{open_forge_git_access, ForgeGitAccess};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const READ_TIMEOUT: Duration = Duration::from_secs(10);
const PUSH_TIMEOUT: Duration = Duration::from_secs(300);

/// Whether the repository field holds a folder rather than a remote URL.
pub fn is_local_path(value: &str) -> bool {
    let value = value.trim();
    let mut chars = value.chars();
    let drive = matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(letter), Some(':'), Some('/' | '\\')) if letter.is_ascii_alphabetic()
    );
    value.starts_with('/')
        || value == "~"
        || value.starts_with("~/")
        || value.starts_with("./")
        || value.starts_with("../")
        || value.starts_with("file://")
        || drive
}

/// The folder a typed or dropped value names: `~` expanded against `home`,
/// `file://` (percent-encoded, as a drop from a browser gives it) decoded.
/// `None` when it is not a local path, or needs a home that is not known.
pub fn local_path(value: &str, home: Option<&Path>) -> Option<PathBuf> {
    let value = value.trim();
    if !is_local_path(value) {
        return None;
    }
    if let Some(rest) = value.strip_prefix("file://") {
        let path = rest.strip_prefix("localhost").unwrap_or(rest);
        return path
            .starts_with('/')
            .then(|| PathBuf::from(percent_decode(path)));
    }
    if value == "~" {
        return home.map(Path::to_path_buf);
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return home.map(|home| home.join(rest));
    }
    Some(PathBuf::from(value))
}

/// [`local_path`] against this user's home directory.
pub fn local_path_here(value: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    local_path(value, home.as_deref())
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = (bytes[index] == b'%')
            .then(|| value.get(index + 1..index + 3))
            .flatten()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Why a folder could not be read as a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutError {
    NotAFolder(PathBuf),
    GitMissing,
    NotARepository(PathBuf),
    Bare(PathBuf),
    TimedOut(PathBuf),
    Git(String),
}

impl fmt::Display for CheckoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckoutError::NotAFolder(path) => {
                write!(f, "{} is not a folder on this computer.", path.display())
            }
            CheckoutError::GitMissing => f.write_str(
                "git is not installed on this computer (or not on the app's PATH), so the folder cannot be read.",
            ),
            CheckoutError::NotARepository(path) => write!(
                f,
                "{} is not a git repository. Choose the folder that holds the checkout, or run `git init` there first.",
                path.display()
            ),
            CheckoutError::Bare(path) => write!(
                f,
                "{} is a bare repository with no working files. Choose a normal checkout.",
                path.display()
            ),
            CheckoutError::TimedOut(path) => {
                write!(f, "git took too long to answer in {}.", path.display())
            }
            CheckoutError::Git(detail) => f.write_str(detail),
        }
    }
}

/// What one git command answered.
pub struct GitOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl GitOutput {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }

    /// The last lines git wrote; its first lines are progress.
    fn failure(&self) -> String {
        let lines: Vec<&str> = self
            .stderr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        lines[lines.len().saturating_sub(2)..].join(" ")
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = pipe.read_to_end(&mut out);
        out
    })
}

/// Run git in `dir`, never prompting, killed after `timeout`.
pub fn run_git(
    dir: &Path,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
) -> Result<GitOutput, CheckoutError> {
    let mut child = Command::new("git")
        .current_dir(dir)
        .args(args)
        .envs(
            env.iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound if dir.is_dir() => CheckoutError::GitMissing,
            std::io::ErrorKind::NotFound => CheckoutError::NotAFolder(dir.to_path_buf()),
            _ => CheckoutError::Git(format!("git could not be started: {error}")),
        })?;
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CheckoutError::TimedOut(dir.to_path_buf()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(error) => {
                return Err(CheckoutError::Git(format!(
                    "git could not be read: {error}"
                )))
            }
        }
    };
    let collect = |handle: Option<std::thread::JoinHandle<Vec<u8>>>| {
        handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default()
    };
    Ok(GitOutput {
        success: status.success(),
        stdout: collect(stdout),
        stderr: String::from_utf8_lossy(&collect(stderr)).into_owned(),
    })
}

fn read(dir: &Path, args: &[&str]) -> Result<GitOutput, CheckoutError> {
    run_git(dir, args, &[], READ_TIMEOUT)
}

/// A read that may legitimately have no answer (no origin, detached HEAD).
fn answer(dir: &Path, args: &[&str]) -> Result<Option<String>, CheckoutError> {
    let output = read(dir, args)?;
    Ok(output
        .success
        .then(|| output.text())
        .filter(|text| !text.is_empty()))
}

/// Work on the default branch that the remote does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unpushed {
    Commits(usize),
    /// The branch has never been pushed.
    Branch,
}

/// What git knows about a checkout on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    /// The top of the working tree, which may be above the folder chosen.
    pub root: PathBuf,
    pub name: String,
    /// `origin`'s URL exactly as configured (SSH or HTTPS).
    pub origin: Option<String>,
    /// `origin`'s HEAD, else the branch checked out, else `main`.
    pub default_branch: String,
    pub has_commits: bool,
    pub unpushed: Option<Unpushed>,
}

/// Read a folder as a checkout. Blocks on git; run it off the UI thread.
pub fn inspect(path: &Path) -> Result<Checkout, CheckoutError> {
    if !path.is_dir() {
        return Err(CheckoutError::NotAFolder(path.to_path_buf()));
    }
    let probe = read(path, &["rev-parse", "--is-bare-repository"])?;
    if !probe.success {
        return Err(CheckoutError::NotARepository(path.to_path_buf()));
    }
    if probe.text() == "true" {
        return Err(CheckoutError::Bare(path.to_path_buf()));
    }
    let root = answer(path, &["rev-parse", "--show-toplevel"])?
        .map(PathBuf::from)
        .ok_or_else(|| CheckoutError::NotARepository(path.to_path_buf()))?;
    let origin = answer(&root, &["config", "--get", "remote.origin.url"])?;
    let origin_head = answer(
        &root,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )?
    .and_then(|head| head.strip_prefix("origin/").map(str::to_owned));
    let current = answer(&root, &["symbolic-ref", "--short", "HEAD"])?;
    let default_branch = origin_head.or(current).unwrap_or_else(|| "main".to_owned());
    let has_commits = read(&root, &["rev-parse", "--verify", "--quiet", "HEAD"])?.success;
    let unpushed = match &origin {
        Some(_) if has_commits => unpushed(&root, &default_branch)?,
        _ => None,
    };
    let name = origin
        .as_deref()
        .and_then(|origin| repository_name_from_remote(Some(origin)))
        .or_else(|| {
            root.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "repository".to_owned());
    Ok(Checkout {
        root,
        name,
        origin,
        default_branch,
        has_commits,
        unpushed,
    })
}

fn unpushed(root: &Path, branch: &str) -> Result<Option<Unpushed>, CheckoutError> {
    let local = format!("refs/heads/{branch}");
    let remote = format!("refs/remotes/origin/{branch}");
    let exists = |reference: &str| {
        read(root, &["rev-parse", "--verify", "--quiet", reference]).map(|output| output.success)
    };
    if !exists(&local)? {
        return Ok(None);
    }
    if !exists(&remote)? {
        return Ok(Some(Unpushed::Branch));
    }
    let count = answer(
        root,
        &["rev-list", "--count", &format!("{remote}..{local}")],
    )?
    .and_then(|count| count.parse::<usize>().ok())
    .unwrap_or(0);
    Ok((count > 0).then_some(Unpushed::Commits(count)))
}

/// `github.com/kadima-tech/home-network` for an SSH or HTTPS remote; the
/// remote as written when it has another shape.
pub fn remote_label(remote: &str) -> String {
    let trimmed = remote.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let (rest, scheme) = match trimmed.split_once("://") {
        Some((_, rest)) => (rest, true),
        None => (trimmed, false),
    };
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let Some((host, path)) = rest.split_once(if scheme { '/' } else { ':' }) else {
        return remote.trim().to_owned();
    };
    let host = host.split(':').next().unwrap_or(host);
    if host.is_empty() || path.is_empty() {
        return remote.trim().to_owned();
    }
    format!("{host}/{}", path.trim_start_matches('/'))
}

/// The note under the summary when the folder holds work the remote lacks.
pub fn unpushed_note(checkout: &Checkout) -> Option<String> {
    let branch = &checkout.default_branch;
    Some(match checkout.unpushed? {
        Unpushed::Commits(count) => format!(
            "{count} commit{} on {branch} exist{} only in this folder. Runs start from the remote, so that work will not be in them until it is pushed.",
            if count == 1 { "" } else { "s" },
            if count == 1 { "s" } else { "" },
        ),
        Unpushed::Branch => format!(
            "{branch} has not been pushed to the remote. Runs start from the remote, so push it before starting work.",
        ),
    })
}

/// `github.com/kadima-tech/home-network · main · 2 local config files found`.
pub fn summary(checkout: &Checkout, config_files: Option<usize>) -> String {
    let mut parts = vec![
        match &checkout.origin {
            Some(origin) => remote_label(origin),
            None => "No remote".to_owned(),
        },
        checkout.default_branch.clone(),
    ];
    match config_files {
        Some(0) => parts.push("no local config files found".to_owned()),
        Some(count) => parts.push(format!(
            "{count} local config file{} found",
            if count == 1 { "" } else { "s" }
        )),
        None => {}
    }
    parts.join(" · ")
}

/// Push every branch of the checkout to a new, empty remote, then record the
/// remote as `origin` when the checkout has none. A failed push changes
/// nothing in the checkout.
pub fn push_branches(
    root: &Path,
    remote_url: &str,
    access: Option<&ForgeGitAccess>,
) -> Result<(), String> {
    let env: Vec<(String, String)> = access
        .map(|access| {
            forge_git_access_env(access, std::iter::empty())
                .into_iter()
                .collect()
        })
        .unwrap_or_default();
    let pushed = run_git(
        root,
        &["push", "--quiet", remote_url, "refs/heads/*:refs/heads/*"],
        &env,
        PUSH_TIMEOUT,
    )
    .map_err(|error| error.to_string())?;
    if !pushed.success {
        return Err(pushed.failure());
    }
    let has_origin = answer(root, &["config", "--get", "remote.origin.url"])
        .map_err(|error| error.to_string())?
        .is_some();
    if !has_origin {
        let added = read(root, &["remote", "add", "origin", remote_url])
            .map_err(|error| error.to_string())?;
        if !added.success {
            return Err(format!(
                "The branches were pushed, but `origin` could not be added to the folder: {}",
                added.failure()
            ));
        }
    }
    Ok(())
}

/// What to tell the user when the repository exists but the push did not happen.
pub fn push_failed_message(remote_url: &str, detail: &str) -> String {
    format!(
        "The repository was created at {remote_url}, but pushing this folder to it failed: {detail} \
         Nothing in the folder was changed. Push it by hand with `git remote add origin {remote_url}` \
         and `git push -u origin --all`, then add the repository again by that URL.",
    )
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A fresh directory under the system temp dir, removed on drop.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "autopilot-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Run git in `dir` with a fixed identity, failing the test on an error.
    pub fn git(dir: &Path, args: &[&str]) -> String {
        let env = [
            ("GIT_AUTHOR_NAME", "Test"),
            ("GIT_AUTHOR_EMAIL", "test@example.com"),
            ("GIT_COMMITTER_NAME", "Test"),
            ("GIT_COMMITTER_EMAIL", "test@example.com"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_SYSTEM", "/dev/null"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
        let output = run_git(dir, args, &env, Duration::from_secs(30)).unwrap();
        assert!(output.success, "git {args:?}: {}", output.stderr);
        output.text()
    }

    /// A repository on `branch` with one commit.
    pub fn repository(dir: &Path, branch: &str) {
        git(dir, &["init", "--quiet", "--initial-branch", branch]);
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        git(dir, &["add", "README.md"]);
        git(dir, &["commit", "--quiet", "-m", "first"]);
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{git, repository, TempDir};
    use super::*;

    #[test]
    fn a_folder_is_told_from_a_remote() {
        for path in [
            "/Volumes/Development/home-network",
            " /tmp/x ",
            "~",
            "~/code/app",
            "./app",
            "../app",
            "file:///Users/me/app",
            "C:\\code\\app",
            "D:/code/app",
        ] {
            assert!(is_local_path(path), "{path}");
        }
        for remote in [
            "git@github.com:acme/app.git",
            "https://github.com/acme/app.git",
            "ssh://git@host:2222/acme/app.git",
            "github.com/acme/app",
            "acme/app",
            "~user/app",
            "",
            "c:relative",
        ] {
            assert!(!is_local_path(remote), "{remote}");
        }
    }

    #[test]
    fn home_and_file_urls_become_paths() {
        let home = Path::new("/Users/me");
        assert_eq!(
            local_path("~/code/app", Some(home)),
            Some(PathBuf::from("/Users/me/code/app"))
        );
        assert_eq!(local_path("~", Some(home)), Some(home.to_path_buf()));
        assert_eq!(local_path("~/code", None), None);
        assert_eq!(
            local_path("file:///Users/me/My%20App", None),
            Some(PathBuf::from("/Users/me/My App"))
        );
        assert_eq!(
            local_path("file://localhost/Users/me/app", None),
            Some(PathBuf::from("/Users/me/app"))
        );
        assert_eq!(local_path("file://other-host/share", None), None);
        assert_eq!(local_path(" /tmp/x ", None), Some(PathBuf::from("/tmp/x")));
        assert_eq!(local_path("git@github.com:acme/app.git", Some(home)), None);
    }

    #[test]
    fn remotes_are_named_and_labelled() {
        assert_eq!(
            remote_label("git@github.com:kadima-tech/home-network.git"),
            "github.com/kadima-tech/home-network"
        );
        assert_eq!(
            remote_label("https://github.com/acme/app.git"),
            "github.com/acme/app"
        );
        assert_eq!(
            remote_label("https://token@github.com/acme/app"),
            "github.com/acme/app"
        );
        assert_eq!(
            remote_label("ssh://git@host.example:2222/acme/app.git"),
            "host.example/acme/app"
        );
        assert_eq!(remote_label("/srv/git/app.git"), "/srv/git/app.git");
    }

    #[test]
    fn a_checkout_with_a_remote_reports_origin_its_head_and_unpushed_work() {
        let upstream = TempDir::new("checkout-upstream");
        git(
            upstream.path(),
            &["init", "--quiet", "--bare", "--initial-branch", "trunk"],
        );
        let work = TempDir::new("checkout-work");
        repository(work.path(), "trunk");
        let url = format!("git@github.com:acme/{}.git", "widgets");
        git(
            work.path(),
            &[
                "remote",
                "add",
                "origin",
                &upstream.path().to_string_lossy(),
            ],
        );
        git(work.path(), &["push", "--quiet", "origin", "trunk"]);
        git(work.path(), &["remote", "set-head", "origin", "trunk"]);
        git(work.path(), &["remote", "set-url", "origin", &url]);

        let nested = work.path().join("src");
        std::fs::create_dir_all(&nested).unwrap();
        let checkout = inspect(&nested).unwrap();
        assert_eq!(checkout.root, work.path());
        assert_eq!(checkout.origin.as_deref(), Some(url.as_str()));
        assert_eq!(checkout.name, "widgets");
        assert_eq!(checkout.default_branch, "trunk");
        assert!(checkout.has_commits);
        assert_eq!(checkout.unpushed, None);
        assert_eq!(
            summary(&checkout, Some(2)),
            "github.com/acme/widgets · trunk · 2 local config files found"
        );
        assert_eq!(
            summary(&checkout, Some(1)),
            "github.com/acme/widgets · trunk · 1 local config file found"
        );
        assert_eq!(unpushed_note(&checkout), None);

        // Another branch is checked out: origin's HEAD still names the default.
        git(work.path(), &["checkout", "--quiet", "-b", "feature"]);
        assert_eq!(inspect(work.path()).unwrap().default_branch, "trunk");
        git(work.path(), &["checkout", "--quiet", "trunk"]);
        std::fs::write(work.path().join("local.txt"), "x").unwrap();
        git(work.path(), &["add", "local.txt"]);
        git(work.path(), &["commit", "--quiet", "-m", "local only"]);
        let ahead = inspect(work.path()).unwrap();
        assert_eq!(ahead.unpushed, Some(Unpushed::Commits(1)));
        assert!(unpushed_note(&ahead)
            .unwrap()
            .starts_with("1 commit on trunk exists only in this folder."));
    }

    #[test]
    fn a_checkout_without_a_remote_uses_the_current_branch_and_the_folder_name() {
        let work = TempDir::new("checkout-local");
        repository(work.path(), "develop");
        let checkout = inspect(work.path()).unwrap();
        assert_eq!(checkout.origin, None);
        assert_eq!(checkout.default_branch, "develop");
        assert_eq!(
            Some(checkout.name.as_str()),
            work.path().file_name().and_then(|name| name.to_str())
        );
        assert_eq!(checkout.unpushed, None);
        assert_eq!(summary(&checkout, None), "No remote · develop");
        assert_eq!(
            summary(&checkout, Some(0)),
            "No remote · develop · no local config files found"
        );
    }

    #[test]
    fn a_branch_that_was_never_pushed_is_said_so() {
        let work = TempDir::new("checkout-unpushed");
        repository(work.path(), "main");
        git(
            work.path(),
            &["remote", "add", "origin", "git@github.com:acme/app.git"],
        );
        let checkout = inspect(work.path()).unwrap();
        assert_eq!(checkout.unpushed, Some(Unpushed::Branch));
        assert!(unpushed_note(&checkout)
            .unwrap()
            .starts_with("main has not been pushed"));
    }

    #[test]
    fn what_is_not_a_checkout_says_why() {
        let dir = TempDir::new("checkout-none");
        assert_eq!(
            inspect(dir.path()),
            Err(CheckoutError::NotARepository(dir.path().to_path_buf()))
        );
        let missing = dir.path().join("nope");
        assert_eq!(
            inspect(&missing),
            Err(CheckoutError::NotAFolder(missing.clone()))
        );
        assert!(CheckoutError::NotAFolder(missing)
            .to_string()
            .ends_with("is not a folder on this computer."));
        let bare = TempDir::new("checkout-bare");
        git(bare.path(), &["init", "--quiet", "--bare"]);
        assert_eq!(
            inspect(bare.path()),
            Err(CheckoutError::Bare(bare.path().to_path_buf()))
        );
        let empty = TempDir::new("checkout-empty");
        git(
            empty.path(),
            &["init", "--quiet", "--initial-branch", "main"],
        );
        let checkout = inspect(empty.path()).unwrap();
        assert!(!checkout.has_commits);
        assert_eq!(checkout.default_branch, "main");
    }

    #[test]
    fn a_slow_git_is_stopped() {
        let dir = TempDir::new("checkout-timeout");
        let started = Instant::now();
        // `git -c alias` runs a shell command that outlives the timeout.
        let result = run_git(
            dir.path(),
            &["-c", "alias.wait=!sleep 20", "wait"],
            &[],
            Duration::from_millis(200),
        );
        assert!(matches!(result, Err(CheckoutError::TimedOut(_))));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn pushing_fills_a_new_remote_and_records_it_as_origin() {
        let remote = TempDir::new("checkout-push-remote");
        git(remote.path(), &["init", "--quiet", "--bare"]);
        let work = TempDir::new("checkout-push-work");
        repository(work.path(), "main");
        git(work.path(), &["branch", "side"]);
        let url = remote.path().to_string_lossy().into_owned();
        push_branches(work.path(), &url, None).unwrap();
        let heads = git(
            remote.path(),
            &["for-each-ref", "--format=%(refname)", "refs/heads"],
        );
        assert_eq!(heads, "refs/heads/main\nrefs/heads/side");
        assert_eq!(
            git(work.path(), &["config", "--get", "remote.origin.url"]),
            url
        );
    }

    #[test]
    fn a_failed_push_leaves_the_checkout_as_it_was_and_says_how_to_push_by_hand() {
        let work = TempDir::new("checkout-push-fail");
        repository(work.path(), "main");
        let missing = work.path().join("no-such-remote.git");
        let error = push_branches(work.path(), &missing.to_string_lossy(), None).unwrap_err();
        assert!(!error.is_empty());
        assert!(
            !read(work.path(), &["config", "--get", "remote.origin.url"])
                .unwrap()
                .success
        );
        let message = push_failed_message("https://github.com/acme/app.git", &error);
        assert!(message.starts_with(
            "The repository was created at https://github.com/acme/app.git, but pushing"
        ));
        assert!(message.contains("git push -u origin --all"));
    }
}
