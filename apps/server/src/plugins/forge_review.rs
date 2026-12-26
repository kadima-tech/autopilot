use autopilot_contracts::js;
use serde_json::{json, Value};

/// A person's review as a forge gets it. The key keeps a repeat from being posted twice.
pub struct PostedReview {
    pub approves: bool,
    pub number: f64,
    pub sha: Option<String>,
    comments: String,
    key: String,
}

/// How the forge has it: as a review of its own, or as a comment because the account may not review this change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum As {
    Review,
    Comment,
}

impl PostedReview {
    pub fn read(input: &Value) -> PostedReview {
        let text = |key: &str| js::to_string(input.get(key).filter(|value| !value.is_null())).unwrap_or_default();
        PostedReview {
            approves: input.get("approves") == Some(&Value::Bool(true)),
            number: js::to_number(input.get("number")),
            sha: Some(text("sha")).filter(|sha| !sha.is_empty()),
            comments: text("comments"),
            key: text("key"),
        }
    }

    pub fn has_comments(&self) -> bool {
        !self.comments.is_empty()
    }

    fn marker(&self) -> String {
        format!("<!-- autopilot-review:{} -->", self.key)
    }

    /// The comments with the marker of this review, which a reader does not see.
    pub fn body(&self) -> String {
        [self.comments.as_str(), &self.marker()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
    }

    /// The same for a place that does not show the decision itself.
    pub fn as_comment(&self) -> String {
        let decision = if self.approves { "Approved in Autopilot." } else { "Changes requested in Autopilot." };
        format!("{decision}\n\n{}", self.body())
    }

    /// This review among what was posted already.
    pub fn among<'a>(&self, posted: &'a [Value]) -> Option<&'a Value> {
        let marker = self.marker();
        posted.iter().find(|entry| entry.get("body").and_then(Value::as_str).is_some_and(|body| body.contains(&marker)))
    }

    pub fn answer(&self, posted: As, existed: bool) -> Value {
        json!({ "postedAs": if posted == As::Review { "review" } else { "comment" }, "existed": existed })
    }
}
