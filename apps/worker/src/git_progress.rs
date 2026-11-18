//! Git's own transfer progress (`git fetch --progress`), reworded for the
//! person watching a run: a first fetch of a large repository takes minutes,
//! and without this the run shows one unchanging line.

use std::sync::LazyLock;

use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Downloading,
    Unpacking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitProgress {
    pub phase: Phase,
    pub percent: u32,
    /// As git reports it, in a person's units: `1.2 GB`.
    pub received: Option<String>,
    pub rate: Option<String>,
}

pub const PROGRESS_INTERVAL_MS: f64 = 5_000.0;

fn unit(raw: &str) -> &'static str {
    match raw {
        "KiB" => "KB",
        "MiB" => "MB",
        "GiB" => "GB",
        _ => "bytes",
    }
}

fn size(value: &str, raw_unit: &str) -> String {
    let number: f64 = value.parse().unwrap_or(0.0);
    format!("{} {}", autopilot_contracts::js::number((number * 10.0).round() / 10.0), unit(raw_unit))
}

/// One line of git's progress output; `None` for anything else on stderr.
pub fn parse_git_progress(line: &str) -> Option<GitProgress> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| {
        let size = r"([\d.]+) (bytes|KiB|MiB|GiB)";
        Regex::new(&format!(
            r"^(?:remote: )?(Counting|Compressing|Receiving|Unpacking|Resolving) (?:objects|deltas):\s+(\d+)% \(\d+/\d+\)(?:, {size}(?: \| {size}/s)?)?"
        ))
        .unwrap()
    });
    let caps = LINE.captures(line.trim())?;
    let phase = match &caps[1] {
        "Counting" | "Compressing" => Phase::Preparing,
        "Receiving" => Phase::Downloading,
        _ => Phase::Unpacking,
    };
    Some(GitProgress {
        phase,
        percent: caps[2].parse().unwrap_or(0),
        received: caps.get(3).zip(caps.get(4)).map(|(value, unit)| size(value.as_str(), unit.as_str())),
        rate: caps.get(5).zip(caps.get(6)).map(|(value, unit)| format!("{}/s", size(value.as_str(), unit.as_str()))),
    })
}

/// `what` is the download in words, as [`remote_label`] gives it.
pub fn git_progress_message(progress: &GitProgress, what: &str) -> String {
    let percent = format!("{}%", progress.percent);
    match progress.phase {
        Phase::Preparing => format!("Preparing to download {what} · {percent}"),
        Phase::Unpacking => format!("Unpacking · {percent}"),
        Phase::Downloading => {
            let mut parts = vec![format!("Downloading {what}"), percent];
            parts.extend(progress.received.as_ref().map(|received| format!("{received} received")));
            parts.extend(progress.rate.clone());
            parts.join(" · ")
        }
    }
}

/// Feed it git's stderr as it arrives; it calls `emit` when the phase changes
/// and otherwise at most once per [`PROGRESS_INTERVAL_MS`].
pub struct ProgressReporter<'a> {
    what: String,
    emit: &'a (dyn Fn(&str) + Sync),
    now: Box<dyn Fn() -> f64 + Send + 'a>,
    rest: String,
    phase: Option<Phase>,
    emitted_at: f64,
}

impl<'a> ProgressReporter<'a> {
    pub fn new(what: &str, emit: &'a (dyn Fn(&str) + Sync)) -> Self {
        Self::with_clock(what, emit, Box::new(autopilot_contracts::js::now_ms))
    }

    pub fn with_clock(what: &str, emit: &'a (dyn Fn(&str) + Sync), now: Box<dyn Fn() -> f64 + Send + 'a>) -> Self {
        Self { what: what.to_owned(), emit, now, rest: String::new(), phase: None, emitted_at: 0.0 }
    }

    pub fn feed(&mut self, chunk: &str) {
        // Git redraws a progress line with a carriage return, so both end an update.
        let text = format!("{}{chunk}", self.rest);
        let mut lines: Vec<&str> = text.split(['\r', '\n']).collect();
        let rest = lines.pop().unwrap_or_default();
        let start = rest.len().saturating_sub(4096);
        let start = (start..=rest.len()).find(|i| rest.is_char_boundary(*i)).unwrap_or(rest.len());
        for line in lines {
            let Some(progress) = parse_git_progress(line) else { continue };
            let at = (self.now)();
            if Some(progress.phase) == self.phase && at - self.emitted_at < PROGRESS_INTERVAL_MS {
                continue;
            }
            self.phase = Some(progress.phase);
            self.emitted_at = at;
            (self.emit)(&git_progress_message(&progress, &self.what));
        }
        self.rest = rest[start..].to_owned();
    }
}

fn remote_host(url: &str) -> Option<String> {
    static SCP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[^@/]+@)?([^:/]+):").unwrap());
    if let Some(caps) = SCP.captures(url) {
        let after = &url[caps.get(0).unwrap().end()..];
        if !after.starts_with('/') {
            return Some(caps[1].to_owned());
        }
    }
    reqwest::Url::parse(url).ok()?.host_str().filter(|host| !host.is_empty()).map(str::to_owned)
}

/// A remote in words: "app from GitHub", "app from git.example.com", or just
/// "app" for a path. Built from the host and the last path segment only, so a
/// credential embedded in the URL never reaches a message.
pub fn remote_label(url: &str) -> String {
    let name = autopilot_contracts::git_access::repository_name_from_remote(Some(url)).unwrap_or_else(|| "the repository".into());
    match remote_host(url.trim()) {
        None => name,
        Some(host) if host.eq_ignore_ascii_case("github.com") => format!("{name} from GitHub"),
        Some(host) => format!("{name} from {host}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn progress_lines_are_read_in_a_persons_units() {
        assert_eq!(
            parse_git_progress("Receiving objects:  42% (420/1000), 1.21 GiB | 12.00 MiB/s"),
            Some(GitProgress { phase: Phase::Downloading, percent: 42, received: Some("1.2 GB".into()), rate: Some("12 MB/s".into()) })
        );
        assert_eq!(parse_git_progress("remote: Counting objects: 100% (5/5), done.").map(|p| p.phase), Some(Phase::Preparing));
        assert_eq!(parse_git_progress("Resolving deltas:  10% (1/10)").map(|p| p.phase), Some(Phase::Unpacking));
        assert_eq!(parse_git_progress("From github.com:acme/app"), None);
    }

    #[test]
    fn messages_name_the_download() {
        let downloading = GitProgress { phase: Phase::Downloading, percent: 42, received: Some("1.2 GB".into()), rate: Some("12 MB/s".into()) };
        assert_eq!(git_progress_message(&downloading, "app from GitHub"), "Downloading app from GitHub · 42% · 1.2 GB received · 12 MB/s");
        let preparing = GitProgress { phase: Phase::Preparing, percent: 7, received: None, rate: None };
        assert_eq!(git_progress_message(&preparing, "app"), "Preparing to download app · 7%");
    }

    #[test]
    fn a_new_phase_reports_at_once_and_a_repeat_waits() {
        let seen = Mutex::new(Vec::new());
        let emit = |message: &str| seen.lock().unwrap().push(message.to_owned());
        let clock = Arc::new(AtomicU64::new(0));
        let reader = clock.clone();
        let mut reporter = ProgressReporter::with_clock("app", &emit, Box::new(move || reader.load(Ordering::SeqCst) as f64));
        reporter.feed("Receiving objects:  10% (1/10)\rReceiving objects:  20% (2/10)\r");
        clock.store(6_000, Ordering::SeqCst);
        reporter.feed("Receiving objects:  30% (3/10)\rResolving deltas:   5% (1/20)\r");
        assert_eq!(*seen.lock().unwrap(), ["Downloading app · 10%", "Downloading app · 30%", "Unpacking · 5%"]);
    }

    #[test]
    fn remotes_are_labelled_without_their_credentials() {
        assert_eq!(remote_label("git@github.com:acme/app.git"), "app from GitHub");
        assert_eq!(remote_label("https://x-access-token:secret@git.example.com/acme/app.git"), "app from git.example.com");
        assert_eq!(remote_label("/srv/repos/app.git"), "app");
        assert_eq!(remote_label("https://x-access-token:s3cret@GitHub.com/acme/app"), "app from GitHub");
        assert_eq!(remote_label("ssh://git@git.example.com:2222/team/tool.git"), "tool from git.example.com");
        assert_eq!(remote_label("file:///srv/forge/app.git"), "app");
    }
}
