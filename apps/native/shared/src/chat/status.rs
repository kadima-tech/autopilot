//! Where a chat's latest turn stands, from the evidence the control plane
//! reports: the turn's status, whether a decision is open, and the turn's
//! own entries. Nothing here invents progress: a turn that stopped reports
//! its stopped state, however quiet its last minutes were.

use super::{ChatEntry, ChatTurnState};
use crate::present::{format_duration, format_elapsed, parse_iso_seconds};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPhase {
    /// Accepted, not yet running on a computer.
    Queued,
    Working,
    /// Running, but needs the user's decision or answer before it can go on.
    Waiting,
    Completed,
    Failed,
    /// Stopped by the user or by a newer message, or lost with its computer.
    Interrupted,
}

impl TurnPhase {
    /// The turn still occupies the chat.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Queued | Self::Working | Self::Waiting)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Working => "Working",
            Self::Waiting => "Waiting for you",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Interrupted => "Interrupted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStatus {
    pub phase: TurnPhase,
    /// The most recent meaningful activity of the turn, if any.
    pub recent: Option<String>,
    /// When the turn's first entry was recorded.
    pub started_at: Option<String>,
    /// When the turn's newest entry was recorded, inside a burst included.
    pub evidence_at: Option<String>,
    /// From the first entry to the newest: what the transcript retains of
    /// the turn's duration.
    pub retained: String,
}

pub fn turn_phase(turn: &ChatTurnState, decision_open: bool) -> Option<TurnPhase> {
    Some(match turn.status.as_str() {
        "queued" => TurnPhase::Queued,
        "pending_approval" => TurnPhase::Waiting,
        "running" | "leased" if decision_open => TurnPhase::Waiting,
        "running" | "leased" => TurnPhase::Working,
        "completed" => TurnPhase::Completed,
        "failed" => TurnPhase::Failed,
        "cancelled" | "canceled" | "interrupted" | "lost" | "stalled" => TurnPhase::Interrupted,
        _ => return None,
    })
}

/// The status of `turn`, from its entries in `entries` (oldest first).
pub fn turn_status(
    turn: &ChatTurnState,
    entries: &[ChatEntry],
    decision_open: bool,
) -> Option<TurnStatus> {
    let phase = turn_phase(turn, decision_open)?;
    let own: Vec<&ChatEntry> = entries
        .iter()
        .filter(|entry| entry.turn_id.as_deref() == Some(turn.id.as_str()))
        .collect();
    let started_at = own.first().map(|entry| entry.created_at.clone());
    let recent = own.iter().rev().find_map(|entry| {
        let activity = entry.activity.as_ref()?;
        let line = if activity.live || activity.summary.is_empty() {
            &activity.label
        } else {
            &activity.summary
        };
        (!line.trim().is_empty()).then(|| line.trim().to_owned())
    });
    let evidence_at = own
        .iter()
        .flat_map(|entry| {
            let nested = entry.activity.iter().flat_map(|activity| &activity.entries);
            std::iter::once(*entry).chain(nested)
        })
        .filter_map(|entry| Some((parse_iso_seconds(&entry.created_at)?, &entry.created_at)))
        .max_by_key(|(seconds, _)| *seconds)
        .map(|(_, at)| at.clone());
    let retained = started_at
        .as_deref()
        .zip(evidence_at.as_deref())
        .map(|(start, end)| format_duration(start, end))
        .unwrap_or_default();
    Some(TurnStatus {
        phase,
        recent,
        started_at,
        evidence_at,
        retained,
    })
}

/// Whether the newest entry of `entries` that carries an error already says
/// `error`, so the same words are not repeated under the transcript.
pub fn transcript_shows_error(entries: &[ChatEntry], error: &str) -> bool {
    let error = error.trim();
    let shown = entries.iter().rev().find_map(|entry| {
        let shown = entry.widget.as_ref()?.text("error");
        (!shown.trim().is_empty()).then_some(shown)
    });
    !error.is_empty() && shown.is_some_and(|shown| shown.trim() == error)
}

/// Seconds without new evidence after which a working turn is reported as
/// observed rather than described.
const SILENT_AFTER: i64 = 120;

/// What the line under the transcript reports: a turn's phase, or that the
/// phase is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Turn(TurnPhase),
    /// The last read failed while the turn was live; this is its last phase.
    Unavailable(TurnPhase),
    /// Showing what an earlier read kept until the current one answers.
    Restoring,
    Empty,
    Loading,
    HistoryError,
}

/// Everything the status line's wording depends on besides the time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusFacts {
    pub kind: StatusKind,
    pub started: Option<i64>,
    pub evidence: Option<i64>,
    pub retained: String,
    /// What the turn is doing: its latest activity, else the surface's line.
    pub description: Option<String>,
    /// Why a queued turn has not started, when the control plane says.
    pub queue_reason: Option<String>,
}

/// The status line's text at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLine {
    pub label: &'static str,
    pub running: bool,
    pub clock: String,
    pub detail: String,
}

fn sentence(text: Option<&str>) -> Option<String> {
    let text = text?.trim().trim_end_matches(['…', '.']).trim();
    (!text.is_empty()).then(|| text.to_owned())
}

impl StatusFacts {
    /// A state with no turn behind it: empty, loading, or a failed load.
    pub fn bare(kind: StatusKind) -> Self {
        Self {
            kind,
            started: None,
            evidence: None,
            retained: String::new(),
            description: None,
            queue_reason: None,
        }
    }

    /// `surface_line` is what the surface says a running turn is doing, used
    /// until the turn has activity of its own.
    pub fn of(
        status: &TurnStatus,
        refreshing: bool,
        errored: bool,
        surface_line: Option<&str>,
        queue_reason: Option<&str>,
    ) -> Self {
        let kind = if refreshing {
            StatusKind::Restoring
        } else if errored && status.phase.is_live() {
            StatusKind::Unavailable(status.phase)
        } else {
            StatusKind::Turn(status.phase)
        };
        let seconds = |at: &Option<String>| at.as_deref().and_then(parse_iso_seconds);
        Self {
            kind,
            started: seconds(&status.started_at),
            evidence: seconds(&status.evidence_at),
            retained: status.retained.clone(),
            description: sentence(status.recent.as_deref()).or_else(|| sentence(surface_line)),
            queue_reason: sentence(queue_reason),
        }
    }

    /// The wording changes with the clock.
    pub fn ticks(&self) -> bool {
        matches!(
            self.kind,
            StatusKind::Turn(TurnPhase::Queued | TurnPhase::Working)
        )
    }

    fn elapsed(&self, now: i64, suffix: &str) -> String {
        match self.started.map(|start| format_elapsed(start, now)) {
            Some(elapsed) if !elapsed.is_empty() => format!("{elapsed} {suffix}"),
            _ => String::new(),
        }
    }

    fn retained_clock(&self) -> String {
        if self.retained.is_empty() {
            String::new()
        } else {
            format!("Duration retained: {}", self.retained)
        }
    }

    fn working_detail(&self, now: i64) -> String {
        let Some(age) = self.evidence.map(|at| (now - at).max(0)) else {
            return "Execution observed · no evidence recorded yet".to_owned();
        };
        if age >= SILENT_AFTER {
            return format!("Execution observed · last evidence {age}s ago · no newer description");
        }
        let description = self.description.as_deref().unwrap_or("Execution observed");
        format!("{description} · last evidence {age}s ago")
    }

    fn turn_line(&self, phase: TurnPhase, now: i64) -> (String, String) {
        match phase {
            TurnPhase::Queued => (
                self.elapsed(now, "queued"),
                match &self.queue_reason {
                    Some(reason) => {
                        format!("Acknowledged in queue · execution not observed · {reason}")
                    }
                    None => "Acknowledged in queue · execution not observed".to_owned(),
                },
            ),
            TurnPhase::Working => (self.elapsed(now, "elapsed"), self.working_detail(now)),
            TurnPhase::Waiting => (
                self.retained_clock(),
                "Input requested · use the existing reply composer".to_owned(),
            ),
            TurnPhase::Completed => (
                if self.retained.is_empty() {
                    String::new()
                } else {
                    format!("{} total", self.retained)
                },
                "Run completed · findings retained".to_owned(),
            ),
            TurnPhase::Failed => (
                self.retained_clock(),
                "Run failed · partial evidence retained".to_owned(),
            ),
            TurnPhase::Interrupted => (
                self.retained_clock(),
                "Run stopped · no final response".to_owned(),
            ),
        }
    }

    pub fn line(&self, now: i64) -> StatusLine {
        let (label, running, (clock, detail)) = match self.kind {
            StatusKind::Turn(phase) => (
                phase.label(),
                phase == TurnPhase::Working,
                self.turn_line(phase, now),
            ),
            StatusKind::Unavailable(last) => (
                "Status unavailable",
                false,
                (
                    self.retained_clock(),
                    format!(
                        "Disconnected · last known {}; outcome unknown",
                        last.label().to_lowercase()
                    ),
                ),
            ),
            StatusKind::Restoring => (
                "Restoring",
                false,
                (
                    self.retained_clock(),
                    "Checking current status · not yet known".to_owned(),
                ),
            ),
            StatusKind::Empty => ("Empty", false, (String::new(), "No messages yet".to_owned())),
            StatusKind::Loading => (
                "Loading",
                false,
                (
                    String::new(),
                    "Loading history · execution unknown".to_owned(),
                ),
            ),
            StatusKind::HistoryError => (
                "History error",
                false,
                (
                    String::new(),
                    "History could not load · retry available".to_owned(),
                ),
            ),
        };
        StatusLine {
            label,
            running,
            clock,
            detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatActivity, ChatWidgetData, WidgetKind};

    fn turn(status: &str) -> ChatTurnState {
        ChatTurnState {
            id: "t1".into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn entry(at: &str, label: &str, live: bool) -> ChatEntry {
        ChatEntry {
            turn_id: Some("t1".into()),
            created_at: at.into(),
            activity: Some(Box::new(ChatActivity {
                label: label.into(),
                live,
                ..Default::default()
            })),
            ..Default::default()
        }
    }

    fn run_failed(error: &str) -> ChatEntry {
        ChatEntry {
            widget: Some(ChatWidgetData {
                kind: WidgetKind::RunStatus,
                data: serde_json::json!({ "status": "failed", "error": error }),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn an_error_the_transcript_ends_on_is_already_shown() {
        let entries = [
            run_failed("No runtime."),
            run_failed("  Could not prepare repository.\n"),
            entry("2026-01-01T00:00:00Z", "Bash", false),
        ];
        assert!(transcript_shows_error(&entries, " Could not prepare repository. "));
        assert!(
            !transcript_shows_error(&entries, "No runtime."),
            "an earlier turn's failure is not this one's"
        );
        assert!(!transcript_shows_error(&entries, "Something else."));
        assert!(!transcript_shows_error(&entries[2..], "No runtime."));
        assert!(!transcript_shows_error(&[], "No runtime."));
        assert!(!transcript_shows_error(&[run_failed("")], ""));
    }

    #[test]
    fn each_state_is_told_apart() {
        for (status, open, phase) in [
            ("queued", false, TurnPhase::Queued),
            ("running", false, TurnPhase::Working),
            ("running", true, TurnPhase::Waiting),
            ("pending_approval", false, TurnPhase::Waiting),
            ("completed", false, TurnPhase::Completed),
            ("failed", false, TurnPhase::Failed),
            ("cancelled", false, TurnPhase::Interrupted),
            ("stalled", false, TurnPhase::Interrupted),
        ] {
            assert_eq!(turn_phase(&turn(status), open), Some(phase), "{status}");
        }
        assert_eq!(turn_phase(&turn("mystery"), false), None);
    }

    #[test]
    fn a_silent_running_turn_still_reports_activity_and_start() {
        let entries = [entry("2026-01-01T00:00:00Z", "Ran tests", true)];
        let status = turn_status(&turn("running"), &entries, false).unwrap();
        assert_eq!(status.phase, TurnPhase::Working);
        assert_eq!(status.recent.as_deref(), Some("Ran tests"));
        assert_eq!(status.started_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(status.evidence_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(status.retained, "");
    }

    #[test]
    fn a_stopped_turn_reports_how_long_it_ran_and_never_a_live_clock() {
        let entries = [
            entry("2026-01-01T00:00:00Z", "a", false),
            entry("2026-01-01T00:01:05Z", "b", false),
        ];
        let status = turn_status(&turn("failed"), &entries, false).unwrap();
        assert!(!status.phase.is_live());
        assert_eq!(status.retained, "1m 5s");
        assert!(!StatusFacts::of(&status, false, false, None, None).ticks());
    }

    #[test]
    fn the_newest_evidence_may_be_inside_a_burst() {
        let mut burst = entry("2026-01-01T00:00:00Z", "a", true);
        burst.activity.as_mut().unwrap().entries = vec![ChatEntry {
            created_at: "2026-01-01T00:00:40Z".into(),
            ..Default::default()
        }];
        let status = turn_status(&turn("running"), &[burst], false).unwrap();
        assert_eq!(status.evidence_at.as_deref(), Some("2026-01-01T00:00:40Z"));
        assert_eq!(status.retained, "40s");
    }

    #[test]
    fn other_turns_entries_are_ignored() {
        let mut other = entry("2026-01-01T00:00:00Z", "old", false);
        other.turn_id = Some("t0".into());
        let status = turn_status(&turn("running"), &[other], false).unwrap();
        assert_eq!(status.recent, None);
        assert_eq!(status.started_at, None);
        assert_eq!(status.evidence_at, None);
    }

    const START: i64 = 1_767_225_600;

    fn facts(kind: StatusKind) -> StatusFacts {
        StatusFacts {
            kind,
            started: Some(START),
            evidence: Some(START + 72),
            retained: "1m 24s".into(),
            description: Some("Inspected activity rendering".into()),
            queue_reason: None,
        }
    }

    fn line(kind: StatusKind, now: i64) -> (&'static str, String, String) {
        let line = facts(kind).line(now);
        (line.label, line.clock, line.detail)
    }

    #[test]
    fn the_status_line_words_each_phase() {
        use StatusKind::*;
        let now = START + 84;
        let text = |label: &'static str, clock: &str, detail: &str| {
            (label, clock.to_owned(), detail.to_owned())
        };
        assert_eq!(
            line(Turn(TurnPhase::Working), now),
            text(
                "Working",
                "1m 24s elapsed",
                "Inspected activity rendering · last evidence 12s ago"
            )
        );
        assert_eq!(
            line(Turn(TurnPhase::Queued), now),
            text(
                "Queued",
                "1m 24s queued",
                "Acknowledged in queue · execution not observed"
            )
        );
        assert_eq!(
            line(Turn(TurnPhase::Waiting), now),
            text(
                "Waiting for you",
                "Duration retained: 1m 24s",
                "Input requested · use the existing reply composer"
            )
        );
        assert_eq!(
            line(Turn(TurnPhase::Completed), now),
            text("Completed", "1m 24s total", "Run completed · findings retained")
        );
        assert_eq!(
            line(Turn(TurnPhase::Failed), now),
            text(
                "Failed",
                "Duration retained: 1m 24s",
                "Run failed · partial evidence retained"
            )
        );
        assert_eq!(
            line(Turn(TurnPhase::Interrupted), now),
            text(
                "Interrupted",
                "Duration retained: 1m 24s",
                "Run stopped · no final response"
            )
        );
        assert_eq!(
            line(Unavailable(TurnPhase::Working), now),
            text(
                "Status unavailable",
                "Duration retained: 1m 24s",
                "Disconnected · last known working; outcome unknown"
            )
        );
        assert_eq!(
            line(Restoring, now),
            text(
                "Restoring",
                "Duration retained: 1m 24s",
                "Checking current status · not yet known"
            )
        );
        for (kind, label, detail) in [
            (Empty, "Empty", "No messages yet"),
            (Loading, "Loading", "Loading history · execution unknown"),
            (
                HistoryError,
                "History error",
                "History could not load · retry available",
            ),
        ] {
            let line = StatusFacts::bare(kind).line(now);
            assert_eq!(
                (line.label, line.clock.as_str(), line.detail.as_str()),
                (label, "", detail)
            );
        }
    }

    #[test]
    fn only_a_working_turn_has_the_running_ring() {
        let now = START + 84;
        assert!(facts(StatusKind::Turn(TurnPhase::Working)).line(now).running);
        for kind in [
            StatusKind::Turn(TurnPhase::Queued),
            StatusKind::Turn(TurnPhase::Completed),
            StatusKind::Unavailable(TurnPhase::Working),
            StatusKind::Restoring,
        ] {
            assert!(!facts(kind).line(now).running, "{kind:?}");
        }
    }

    #[test]
    fn last_evidence_ages_with_the_clock_and_goes_silent() {
        let working = facts(StatusKind::Turn(TurnPhase::Working));
        assert_eq!(
            working.line(START + 72 + 119).detail,
            "Inspected activity rendering · last evidence 119s ago"
        );
        assert_eq!(
            working.line(START + 72 + 132).detail,
            "Execution observed · last evidence 132s ago · no newer description"
        );
        let mut bare = working.clone();
        bare.description = None;
        assert_eq!(
            bare.line(START + 84).detail,
            "Execution observed · last evidence 12s ago"
        );
        bare.evidence = None;
        assert_eq!(
            bare.line(START + 84).detail,
            "Execution observed · no evidence recorded yet"
        );
        assert!(working.ticks());
    }

    #[test]
    fn facts_follow_the_read_state_and_the_surface() {
        let entries = [entry("2026-01-01T00:00:00Z", "", true)];
        let status = turn_status(&turn("running"), &entries, false).unwrap();
        let kind =
            |refreshing, errored| StatusFacts::of(&status, refreshing, errored, None, None).kind;
        assert_eq!(kind(false, false), StatusKind::Turn(TurnPhase::Working));
        assert_eq!(
            kind(false, true),
            StatusKind::Unavailable(TurnPhase::Working)
        );
        assert_eq!(kind(true, true), StatusKind::Restoring);
        let done = turn_status(&turn("completed"), &entries, false).unwrap();
        assert_eq!(
            StatusFacts::of(&done, false, true, None, None).kind,
            StatusKind::Turn(TurnPhase::Completed)
        );
        let facts = StatusFacts::of(
            &status,
            false,
            false,
            Some("Project manager is working…"),
            Some("Waiting for runtime capacity…"),
        );
        assert_eq!(
            facts.description.as_deref(),
            Some("Project manager is working")
        );
        assert_eq!(facts.started, Some(START));
        let mut queued = facts.clone();
        queued.kind = StatusKind::Turn(TurnPhase::Queued);
        assert_eq!(
            queued.line(START + 5).detail,
            "Acknowledged in queue · execution not observed · Waiting for runtime capacity"
        );
    }
}
