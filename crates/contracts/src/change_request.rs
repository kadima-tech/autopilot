//! Repository providers and change requests (`index.ts`): the one reading of a
//! forge's mergeability that the UI and the merge command both use.

use std::sync::OnceLock;

use regex::Regex;

use crate::view;

#[view]
pub struct ProviderCapabilities {
    /// Can push branches to a remote.
    pub push: bool,
    /// Can open reviewable change requests (PR / MR).
    pub change_requests: bool,
}

#[view]
pub struct ProviderStatus {
    pub id: String,
    pub label: String,
    pub available: bool,
    /// Who is authenticated, or what is missing.
    pub detail: String,
    pub account: Option<String>,
    pub host: Option<String>,
    pub capabilities: ProviderCapabilities,
}

/// The provider's view of a change request, with a normalised mergeability.
#[view]
pub struct ChangeRequestStatus {
    pub provider: String,
    pub number: i64,
    pub url: String,
    /// Provider lifecycle state, verbatim.
    pub state: String,
    pub merged: bool,
    /// Missing means "not a draft".
    #[contract(optional)]
    pub draft: Option<bool>,
    pub mergeable: Option<bool>,
    /// mergeable | conflicting | blocked | behind | unstable | draft | unknown | merged
    pub mergeable_state: String,
    pub head_branch: Option<String>,
    pub head_sha: Option<String>,
    pub base_sha: Option<String>,
    pub merge_commit_sha: Option<String>,
}

const CONFLICT_MERGE_STATES: &[&str] = &["conflicting", "dirty", "cannot_be_merged", "conflict"];
const MERGEABLE_MERGE_STATES: &[&str] = &[
    "mergeable",
    "clean",
    "can_be_merged",
    "unstable",
    "behind",
    "has_hooks",
];

pub fn is_conflicting_merge_state(state: Option<&str>) -> bool {
    CONFLICT_MERGE_STATES.contains(&state.unwrap_or_default().to_lowercase().as_str())
}

pub fn is_mergeable_merge_state(state: Option<&str>) -> bool {
    MERGEABLE_MERGE_STATES.contains(&state.unwrap_or_default().to_lowercase().as_str())
}

#[crate::contract]
pub enum ChangeRequestReadiness {
    Merged,
    Draft,
    Conflict,
    Blocked,
    Ready,
    Unknown,
}

/// A draft is not a reviewable change yet, regardless of mergeability.
pub fn is_change_request_draft(change: Option<&ChangeRequestStatus>) -> bool {
    change.is_some_and(|change| is_draft_state(change.draft == Some(true), &change.mergeable_state))
}

fn is_draft_state(draft: bool, mergeable_state: &str) -> bool {
    draft || mergeable_state.to_lowercase() == "draft"
}

/// Readiness from the four fields it reads, for clients that keep their own
/// (lenient) copy of a change request.
pub fn readiness_of(
    merged: bool,
    draft: bool,
    mergeable: Option<bool>,
    mergeable_state: &str,
) -> ChangeRequestReadiness {
    if merged {
        return ChangeRequestReadiness::Merged;
    }
    if is_draft_state(draft, mergeable_state) {
        return ChangeRequestReadiness::Draft;
    }
    let state = if mergeable_state.is_empty() {
        "unknown".to_string()
    } else {
        mergeable_state.to_lowercase()
    };
    if is_conflicting_merge_state(Some(&state)) {
        return ChangeRequestReadiness::Conflict;
    }
    if mergeable == Some(false) {
        return if state == "unknown" {
            ChangeRequestReadiness::Unknown
        } else {
            ChangeRequestReadiness::Blocked
        };
    }
    if is_mergeable_merge_state(Some(&state)) {
        return ChangeRequestReadiness::Ready;
    }
    if state == "unknown" || state.is_empty() {
        return ChangeRequestReadiness::Unknown;
    }
    ChangeRequestReadiness::Blocked
}

/// Deliberately conservative: only a state the provider calls mergeable is ready.
pub fn change_request_readiness(change: Option<&ChangeRequestStatus>) -> ChangeRequestReadiness {
    match change {
        Some(change) => readiness_of(
            change.merged,
            change.draft == Some(true),
            change.mergeable,
            &change.mergeable_state,
        ),
        None => ChangeRequestReadiness::Unknown,
    }
}

pub fn is_change_request_mergeable(change: Option<&ChangeRequestStatus>) -> bool {
    change_request_readiness(change) == ChangeRequestReadiness::Ready
}

/// Why the merge action is unavailable, or `None` when it may proceed.
pub fn change_request_blocker(change: Option<&ChangeRequestStatus>, noun: &str) -> Option<String> {
    let change = change?;
    blocker_for(
        change_request_readiness(Some(change)),
        &change.provider,
        &change.mergeable_state,
        noun,
    )
}

/// The blocker sentence for a readiness, from the fields it names.
pub fn blocker_for(
    readiness: ChangeRequestReadiness,
    provider: &str,
    mergeable_state: &str,
    noun: &str,
) -> Option<String> {
    match readiness {
        ChangeRequestReadiness::Merged
        | ChangeRequestReadiness::Ready
        | ChangeRequestReadiness::Unknown => None,
        ChangeRequestReadiness::Draft => Some(format!(
            "This {noun} is still a draft on {provider}; mark it ready for review before merging."
        )),
        ChangeRequestReadiness::Conflict => Some(format!(
            "This {noun} is conflicting on {provider}; resolve the conflict before merging."
        )),
        ChangeRequestReadiness::Blocked => {
            let state = if mergeable_state.is_empty() {
                "blocked".to_string()
            } else {
                mergeable_state.to_lowercase()
            };
            Some(format!(
                "This {noun} is not mergeable on {provider} (state: {state})."
            ))
        }
    }
}

/// The number of a linked PR/MR, preferring the stored number over the URL.
pub fn change_request_number(pr_number: Option<f64>, pr_url: Option<&str>) -> Option<i64> {
    if let Some(number) = pr_number {
        if number.is_finite() && number > 0.0 {
            return Some(number as i64);
        }
    }
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let pattern = NUMBER.get_or_init(|| Regex::new(r"(?:pulls?|merge_requests)/(\d+)").unwrap());
    pattern
        .captures(pr_url.unwrap_or_default())?
        .get(1)?
        .as_str()
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(state: &str, mergeable: Option<bool>) -> ChangeRequestStatus {
        ChangeRequestStatus {
            provider: "github".into(),
            number: 1,
            url: String::new(),
            state: "open".into(),
            merged: false,
            draft: None,
            mergeable,
            mergeable_state: state.into(),
            head_branch: None,
            head_sha: None,
            base_sha: None,
            merge_commit_sha: None,
        }
    }

    #[test]
    fn readiness_is_conservative() {
        assert_eq!(
            change_request_readiness(Some(&change("clean", Some(true)))),
            ChangeRequestReadiness::Ready
        );
        assert_eq!(
            change_request_readiness(Some(&change("dirty", None))),
            ChangeRequestReadiness::Conflict
        );
        assert_eq!(
            change_request_readiness(Some(&change("unknown", Some(false)))),
            ChangeRequestReadiness::Unknown
        );
        assert_eq!(
            change_request_readiness(Some(&change("blocked", None))),
            ChangeRequestReadiness::Blocked
        );
        assert_eq!(
            change_request_readiness(None),
            ChangeRequestReadiness::Unknown
        );
        assert_eq!(
            change_request_blocker(Some(&change("BEHIND", Some(false))), "pull request").as_deref(),
            Some("This pull request is not mergeable on github (state: behind).")
        );
    }

    #[test]
    fn numbers_come_from_the_record_or_the_url() {
        assert_eq!(change_request_number(Some(12.0), None), Some(12));
        assert_eq!(
            change_request_number(None, Some("https://github.com/o/r/pull/34")),
            Some(34)
        );
        assert_eq!(
            change_request_number(Some(0.0), Some("https://gitlab.com/o/r/-/merge_requests/5")),
            Some(5)
        );
        assert_eq!(change_request_number(None, None), None);
    }
}
