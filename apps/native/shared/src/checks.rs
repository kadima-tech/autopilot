//! A check as one status row: where it stands, and whether trying it again
//! makes sense. The verify inspector's steps (what the worker established,
//! or a local attempt on this machine) and the reviewer's run, test and
//! screenshot results all read through here, so a check looks the same
//! wherever it is listed.

use crate::verify::{StepRun, Tone, VerifyOutcome, VerifyStep};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Passed,
    Failed,
    /// Running now, or being stopped.
    Running,
    /// Nothing established either way: the worker did not run it, or it was
    /// skipped or held back by something that needs doing first.
    Unverified,
}

impl CheckState {
    /// The worker's evidence word (`passed`, `failed`, anything else).
    pub fn from_evidence(state: &str) -> Self {
        match state {
            "passed" => Self::Passed,
            "failed" => Self::Failed,
            _ => Self::Unverified,
        }
    }

    /// The status word a screen reader and a tooltip use.
    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "Passed",
            Self::Failed => "Failed",
            Self::Running => "Running",
            Self::Unverified => "Not verified",
        }
    }

    /// A failed check offers Retry.
    pub fn retryable(self) -> bool {
        self == Self::Failed
    }
}

/// A verify step: a local attempt on this machine says how it went here; a
/// stopped one, or none, leaves the worker's evidence.
pub fn step_state(step: &VerifyStep, local: Option<&StepRun>) -> CheckState {
    match local.map(|run| run.status.as_str()) {
        Some("running" | "stopping") => CheckState::Running,
        Some("passed") => CheckState::Passed,
        Some("failed" | "error" | "unknown") => CheckState::Failed,
        _ => CheckState::from_evidence(&step.evidence.state),
    }
}

/// A step's detail line: the local attempt's status when there is one, then
/// what the worker established.
pub fn step_detail(step: &VerifyStep, local: Option<&StepRun>) -> String {
    match local {
        Some(run) if !step.evidence.detail.is_empty() => {
            format!("{} · {}", run.status_line(), step.evidence.detail)
        }
        Some(run) => run.status_line(),
        None => step.evidence.detail.clone(),
    }
}

/// A finished run, test or screenshot: its exit when it ran, else whether not
/// running it is a problem.
pub fn outcome_state(outcome: &VerifyOutcome) -> CheckState {
    match outcome.state.tone() {
        Tone::Ran if outcome.ok => CheckState::Passed,
        Tone::Ran | Tone::Error => CheckState::Failed,
        Tone::Neutral | Tone::Warning => CheckState::Unverified,
    }
}

/// The detail under a finished outcome: its own words, prefixed by why it
/// did not run when it did not.
pub fn outcome_detail(outcome: &VerifyOutcome) -> String {
    if outcome.state.ran() {
        return outcome.detail.clone();
    }
    match (outcome.state.title(), outcome.detail.as_str()) {
        (title, "") => title.to_owned(),
        (title, detail) => format!("{title}: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::{StepEvidence, VerifyState};

    fn step(evidence: &str, detail: &str) -> VerifyStep {
        VerifyStep {
            evidence: StepEvidence {
                state: evidence.into(),
                detail: detail.into(),
            },
            ..Default::default()
        }
    }

    fn run(status: &str) -> StepRun {
        StepRun {
            status: status.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_workers_evidence_stands_until_a_local_attempt() {
        assert_eq!(step_state(&step("passed", ""), None), CheckState::Passed);
        assert_eq!(step_state(&step("failed", ""), None), CheckState::Failed);
        assert_eq!(step_state(&step("unverified", ""), None), CheckState::Unverified);
        assert_eq!(step_state(&step("", ""), None), CheckState::Unverified);
        let passed = step("passed", "");
        assert_eq!(step_state(&passed, Some(&run("running"))), CheckState::Running);
        assert_eq!(step_state(&passed, Some(&run("stopping"))), CheckState::Running);
        assert_eq!(step_state(&passed, Some(&run("failed"))), CheckState::Failed);
        assert_eq!(step_state(&passed, Some(&run("unknown"))), CheckState::Failed);
        assert_eq!(step_state(&step("failed", ""), Some(&run("passed"))), CheckState::Passed);
        assert_eq!(step_state(&passed, Some(&run("stopped"))), CheckState::Passed);
    }

    #[test]
    fn only_a_failure_offers_retry() {
        assert!(CheckState::Failed.retryable());
        for state in [CheckState::Passed, CheckState::Running, CheckState::Unverified] {
            assert!(!state.retryable());
        }
    }

    #[test]
    fn the_detail_puts_the_local_attempt_first() {
        let s = step("passed", "Ran by the worker");
        assert_eq!(step_detail(&s, None), "Ran by the worker");
        assert_eq!(step_detail(&s, Some(&run("running"))), "Local running · Ran by the worker");
        assert_eq!(step_detail(&step("unverified", ""), Some(&run("failed"))), "Local failed");
    }

    #[test]
    fn an_outcome_that_did_not_run_says_why() {
        let ran = |ok| VerifyOutcome {
            ok,
            detail: "3 passed".into(),
            ..Default::default()
        };
        assert_eq!(outcome_state(&ran(true)), CheckState::Passed);
        assert_eq!(outcome_state(&ran(false)), CheckState::Failed);
        assert_eq!(outcome_detail(&ran(true)), "3 passed");
        let refused = |state| VerifyOutcome {
            state,
            detail: "why".into(),
            ..Default::default()
        };
        assert_eq!(outcome_state(&refused(VerifyState::Skipped)), CheckState::Unverified);
        assert_eq!(outcome_state(&refused(VerifyState::NoCheckout)), CheckState::Unverified);
        assert_eq!(outcome_state(&refused(VerifyState::Stale)), CheckState::Failed);
        assert_eq!(outcome_detail(&refused(VerifyState::Skipped)), "Skipped: why");
    }
}
