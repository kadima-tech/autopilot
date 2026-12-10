use crate::verify::{StepRun, Tone, VerifyOutcome, VerifyStep};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Passed,
    Failed,
    Running,
    /// Nothing established either way: not run, skipped, or held back.
    Unverified,
}

impl CheckState {
    pub fn from_evidence(state: &str) -> Self {
        match state {
            "passed" => Self::Passed,
            "failed" => Self::Failed,
            _ => Self::Unverified,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "Passed",
            Self::Failed => "Failed",
            Self::Running => "Running",
            Self::Unverified => "Not verified",
        }
    }

    pub fn retryable(self) -> bool {
        self == Self::Failed
    }
}

pub fn step_state(step: &VerifyStep, local: Option<&StepRun>) -> CheckState {
    match local.map(|run| run.status.as_str()) {
        Some("running" | "stopping") => CheckState::Running,
        Some("passed") => CheckState::Passed,
        Some("failed" | "error" | "unknown") => CheckState::Failed,
        _ => CheckState::from_evidence(&step.evidence.state),
    }
}

pub fn step_detail(step: &VerifyStep, local: Option<&StepRun>) -> String {
    match local {
        Some(run) if !step.evidence.detail.is_empty() => {
            format!("{} · {}", run.status_line(), step.evidence.detail)
        }
        Some(run) => run.status_line(),
        None => step.evidence.detail.clone(),
    }
}

pub fn outcome_state(outcome: &VerifyOutcome) -> CheckState {
    match outcome.state.tone() {
        Tone::Ran if outcome.ok => CheckState::Passed,
        Tone::Ran | Tone::Error => CheckState::Failed,
        Tone::Neutral | Tone::Warning => CheckState::Unverified,
    }
}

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
