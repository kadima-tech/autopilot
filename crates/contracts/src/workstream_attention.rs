//! What a workstream's derived attention says about commits one computer
//! holds unpushed: `packages/contracts/src/workstream-attention.ts`.
//! `fixtures/workstream-attention.json` holds the TypeScript answers.

use crate::domain::PushRefusalKind;
use crate::js;

/// What has to change before a refused push can succeed.
pub fn push_refusal_fix(kind: PushRefusalKind) -> &'static str {
    match kind {
        PushRefusalKind::WorkflowScope => "The forge credential may not change GitHub Actions workflows (`.github/workflows/`). Reconnect GitHub with the `workflow` scope, or give the token that permission, then try the push again.",
        PushRefusalKind::Credential => "The forge refused the credential. Reconnect the forge with an account that can push to the repository, then try the push again.",
        PushRefusalKind::Rule => "A protected branch, hook or repository rule on the forge refused the branch. Change the rule, then try the push again.",
        PushRefusalKind::BranchMoved | PushRefusalKind::Other => "Try the push again.",
    }
}

fn short_sha(sha: &str) -> String {
    js::slice(sha, 0, 7)
}

/// The attention for commits the forge refused: `(title, detail)`.
pub fn unpushed_refused_attention(computer: &str, sha: &str, kind: PushRefusalKind) -> (String, String) {
    (
        format!("The forge refused the push from {computer}"),
        format!(
            "{computer} holds commits of this workstream that the forge refused ({}). {} Or discard them: the next run then starts from what the forge has, without that work.",
            short_sha(sha),
            push_refusal_fix(kind)
        ),
    )
}

/// What the user is told about commits one computer holds unpushed, with the way out when it will not come back.
pub fn unpushed_attention_detail(computer: &str, sha: &str) -> String {
    format!(
        "{computer} holds commits of this workstream that never reached the forge ({}). The next run waits for that computer and pushes them. If it will not come back, discard them: the next run then starts on another computer from what the forge has, without that work.",
        short_sha(sha)
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::Value;

    pub(crate) fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../packages/contracts/src/fixtures/workstream-attention.json")).expect("workstream-attention.json parses")
    }

    fn kind(value: &Value) -> PushRefusalKind {
        crate::schema::parse(value).expect("a refusal kind")
    }

    #[test]
    fn every_vector_gets_the_typescript_answer() {
        let vectors = vectors();
        for case in vectors["fixes"].as_array().unwrap() {
            assert_eq!(push_refusal_fix(kind(&case["kind"])), case["fix"], "{case}");
        }
        for case in vectors["unpushed"].as_array().unwrap() {
            let detail = unpushed_attention_detail(case["computer"].as_str().unwrap(), case["sha"].as_str().unwrap());
            assert_eq!(detail, case["detail"], "{case}");
        }
        for case in vectors["refused"].as_array().unwrap() {
            let (title, detail) = unpushed_refused_attention(case["computer"].as_str().unwrap(), case["sha"].as_str().unwrap(), kind(&case["kind"]));
            assert_eq!((title.as_str(), detail.as_str()), (case["attention"]["title"].as_str().unwrap(), case["attention"]["detail"].as_str().unwrap()), "{case}");
        }
    }
}
