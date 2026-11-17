//! Where a chat's latest turn stands, from the evidence the control plane
//! reports: the turn's status, whether a decision is open, and the turn's
//! own entries. Nothing here invents progress: a turn that stopped reports
//! its stopped state, however quiet its last minutes were.

use super::{ChatEntry, ChatTurnState};
use crate::present::{format_elapsed, parse_iso_seconds};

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
    /// The turn still occupies the chat, so its clock runs.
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
    /// The duration, once the turn is over and its entries say how long.
    pub finished_in: String,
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
    let finished_in = if phase.is_live() {
        String::new()
    } else {
        let bounds = own
            .first()
            .zip(own.last())
            .and_then(|(first, last)| {
                Some((
                    parse_iso_seconds(&first.created_at)?,
                    parse_iso_seconds(&last.created_at)?,
                ))
            })
            .map(|(start, end)| format_elapsed(start, end));
        bounds.unwrap_or_default()
    };
    Some(TurnStatus {
        phase,
        recent,
        started_at,
        finished_in,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatActivity;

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
        assert_eq!(status.finished_in, "");
    }

    #[test]
    fn a_stopped_turn_reports_how_long_it_ran_and_never_a_live_clock() {
        let entries = [
            entry("2026-01-01T00:00:00Z", "a", false),
            entry("2026-01-01T00:01:05Z", "b", false),
        ];
        let status = turn_status(&turn("failed"), &entries, false).unwrap();
        assert!(!status.phase.is_live());
        assert_eq!(status.finished_in, "1m 5s");
    }

    #[test]
    fn other_turns_entries_are_ignored() {
        let mut other = entry("2026-01-01T00:00:00Z", "old", false);
        other.turn_id = Some("t0".into());
        let status = turn_status(&turn("running"), &[other], false).unwrap();
        assert_eq!(status.recent, None);
        assert_eq!(status.started_at, None);
    }
}
