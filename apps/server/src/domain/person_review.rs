//! What a person decides about a change that went through review.

use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::commands::WorkstreamReview;
use autopilot_contracts::delegations::{DelegationOutcome, PersonDecision, ReviewStage};
use autopilot_contracts::js;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Row};

use crate::domain::change_sync::{linked_change_request, read_change};
use crate::domain::ci_responder::{clip, OBJECTIVE_CHARS};
use crate::domain::delegations::{self, Reviewed};
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::projector::lock_workstream;
use crate::domain::review_handoffs::{self, Moving, AWAITS_THE_USER};
use crate::domain::store::append_workstream;
use crate::domain::workstream_lifecycle::{self as lifecycle, text};
use crate::plugins::review;

const FORGE_TIMEOUT: Duration = Duration::from_secs(30);
const NO_CHANGE: &str = "This work has no change request to approve.";
const MOVED_ON: &str = "This change does not wait for you any more.";

/// One at a time, so that a repeat finds what the first one posted on the forge.
static DECIDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Handoff {
    id: String,
    run_id: String,
    round: i32,
    stage: ReviewStage,
    reviewed_head: Option<String>,
    waits: bool,
    /// The last thing a person decided about it.
    last: Option<Decided>,
}

struct Decided {
    decision: PersonDecision,
    head: Option<String>,
    comments: Option<String>,
}

async fn latest_handoff(db: &mut PgConnection, workstream_id: &str) -> Result<Option<Handoff>> {
    let row = sqlx::query(&format!(
        "select h.id, h.run_id, h.round, h.stage, h.reviewed_head, ({AWAITS_THE_USER}) as waits, p.decision, p.head, p.comments
           from review_handoffs h join workstreams w on w.id = h.workstream_id {}
          where h.workstream_id = $1 order by h.created_at desc, h.id desc limit 1",
        review_handoffs::PERSONS_WORD
    ))
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let stage: String = row.try_get("stage")?;
    let decision = row.try_get::<Option<String>, _>("decision")?.and_then(|decision| PersonDecision::from_wire(&decision));
    let (head, comments) = (row.try_get("head")?, row.try_get("comments")?);
    Ok(Some(Handoff {
        id: row.try_get("id")?,
        run_id: row.try_get("run_id")?,
        round: row.try_get("round")?,
        stage: ReviewStage::from_wire(&stage).ok_or_else(|| anyhow::anyhow!("a review has a stage this server does not know"))?,
        reviewed_head: row.try_get("reviewed_head")?,
        waits: row.try_get("waits")?,
        last: decision.map(|decision| Decided { decision, head, comments }),
    }))
}

impl Handoff {
    /// Whether this is what the person decided about it already.
    fn has(&self, input: &WorkstreamReview) -> bool {
        let Some(last) = self.last.as_ref().filter(|last| last.decision == input.decision) else { return false };
        match input.decision {
            PersonDecision::Approve => self.stage == ReviewStage::Approved && self.reviewed_head == input.head && last.head == input.head,
            PersonDecision::RequestChanges => matches!(self.stage, ReviewStage::Returning | ReviewStage::Returned) && last.comments == input.comments && last.head == input.head,
        }
    }

    fn refusal(&self) -> &'static str {
        match self.stage {
            ReviewStage::Opening | ReviewStage::Reviewing => "This change is still in review. You can decide on it when the review ends.",
            ReviewStage::Returning | ReviewStage::Returned => "This change is back with its engineer already. Send the workstream a message to add something.",
            _ => MOVED_ON,
        }
    }
}

/// Reads the change from the forge, which also records where it is now.
async fn change_now(reach: &Reach<'_>, workstream_id: &str) -> Result<Result<Value, String>> {
    Ok(match tokio::time::timeout(FORGE_TIMEOUT, read_change(reach.db, reach.host, workstream_id)).await {
        Ok(read) => read?.map_err(|failure| failure.error),
        Err(_) => Err("The forge did not answer in time.".into()),
    })
}

fn not_open(change: &Value) -> Option<&'static str> {
    let state = change.get("state").and_then(Value::as_str).unwrap_or_default().to_lowercase();
    if js::truthy(change.get("merged")) || state == "merged" {
        return Some("This change is merged already.");
    }
    (state == "closed").then_some("This change request is closed.")
}

fn moved_head(read: Option<&str>, head: Option<&str>) -> Option<String> {
    (read != head).then(|| format!("The head is {} but you read {}; refusing to approve commits you did not read.", head.unwrap_or("unknown"), read.unwrap_or("no commit")))
}

fn key_of(handoff: &Handoff, input: &WorkstreamReview) -> String {
    let parts = [handoff.id.as_str(), input.decision.as_str(), input.head.as_deref().unwrap_or_default(), input.comments.as_deref().unwrap_or_default()];
    let digest = Sha256::digest(parts.join("\n"));
    digest.iter().take(12).map(|byte| format!("{byte:02x}")).collect()
}

/// Posts the review on the forge. A forge that already has it says so.
async fn post(reach: &Reach<'_>, handoff: &Handoff, input: &WorkstreamReview, head: Option<&str>) -> Result<Result<Value, String>> {
    let Some(ws) = lifecycle::row(reach.db, "workstreams", &input.workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let linked = match linked_change_request(reach.db, reach.host, &ws).await? {
        Ok(linked) => linked,
        Err(failure) => return Ok(Err(failure.error)),
    };
    let request = json!({
        "repo": linked.repo,
        "number": linked.number,
        "sha": head,
        "approves": input.decision == PersonDecision::Approve,
        "comments": input.comments,
        "key": key_of(handoff, input),
    });
    Ok(match tokio::time::timeout(FORGE_TIMEOUT, reach.host.forge_call(&linked.provider, "reviewChangeRequest", json!([request]))).await {
        Ok(posted) => posted.map_err(|error| error.message),
        Err(_) => Err("The forge did not answer in time.".into()),
    })
}

fn answer(input: &WorkstreamReview, posted: Option<&Value>, existed: bool) -> Value {
    json!({
        "workstreamId": input.workstream_id,
        "decision": input.decision,
        "head": input.head,
        "postedAs": posted.map(|posted| posted["postedAs"].clone()),
        "existed": existed,
    })
}

/// Records the decision and what follows from it. `None` when the change went on in the meantime.
async fn record(reach: &Reach<'_>, input: &WorkstreamReview, handoff_id: &str, actor_id: &str) -> Result<Option<String>> {
    let mut tx = reach.db.begin().await?;
    lock_workstream(&mut tx, &input.workstream_id).await?;
    let Some(handoff) = latest_handoff(&mut tx, &input.workstream_id).await?.filter(|handoff| handoff.id == handoff_id && handoff.waits) else { return Ok(None) };
    sqlx::query("insert into person_reviews (id, handoff_id, decision, stage, head, comments, actor_id) values ($1,$2,$3,$4,$5,$6,$7)")
        .bind(new_id("prev"))
        .bind(&handoff.id)
        .bind(input.decision.as_str())
        .bind(handoff.stage.as_str())
        .bind(&input.head)
        .bind(&input.comments)
        .bind(actor_id)
        .execute(&mut *tx)
        .await?;
    let comments = input.comments.as_deref().unwrap_or_default();
    let (stage, feedback, said) = match input.decision {
        PersonDecision::Approve => (ReviewStage::Approved, None, "Approved. Merging it is a step of its own."),
        PersonDecision::RequestChanges => {
            let asked = format!("A person reviewed this branch's pull request and asked for changes.\n\n{comments}\n\n{}", review::ADDRESS_COMMENTS);
            (ReviewStage::Returning, Some(clip(&asked, OBJECTIVE_CHARS)), "Changes requested. The comments go to the engineer.")
        }
    };
    let approved = input.head.as_deref().filter(|_| input.decision == PersonDecision::Approve);
    sqlx::query("update review_handoffs set stage = $2, feedback = $3, reviewed_head = coalesce($4, reviewed_head), updated_at = now() where id = $1")
        .bind(&handoff.id)
        .bind(stage.as_str())
        .bind(&feedback)
        .bind(approved)
        .execute(&mut *tx)
        .await?;
    if stage == ReviewStage::Returning || handoff.stage != ReviewStage::Approved {
        delegations::taken_up_for_review(&mut tx, &input.workstream_id).await?;
    }
    if stage == ReviewStage::Approved && handoff.stage != ReviewStage::Approved {
        let reviewed = Reviewed { outcome: DelegationOutcome::Approved, said: if comments.is_empty() { "A person approved the change." } else { comments }, round: handoff.round, by_person: true };
        delegations::reviewed(&mut tx, &input.workstream_id, &handoff.run_id, &reviewed).await?;
    }
    let mut decided = json!({ "decision": input.decision, "message": said });
    for (key, value) in [("head", &input.head), ("comments", &input.comments)] {
        if let Some(value) = value {
            decided[key] = json!(value);
        }
    }
    append_workstream(&mut tx, &input.workstream_id, &[("review.decided", decided)], actor_id).await?;
    tx.commit().await?;
    Ok(Some(feedback.unwrap_or_default()))
}

/// Approves the change, or sends it back to its engineer. The forge has the review before Autopilot goes on with it, so
/// that one it refuses changes nothing.
pub async fn decide(reach: &Reach<'_>, input: &WorkstreamReview, actor_id: &str) -> Result<Result<Value, String>> {
    let _one = DECIDING.lock().await;
    let workstream_id = input.workstream_id.as_str();
    let handoff = latest_handoff(&mut *reach.db.acquire().await?, workstream_id).await?;
    let Some(handoff) = handoff else { return Ok(Err("This work did not go through review, so there is nothing to decide on.".into())) };
    if handoff.has(input) {
        return Ok(Ok(answer(input, None, true)));
    }
    if !handoff.waits {
        return Ok(Err(handoff.refusal().into()));
    }
    let approves = input.decision == PersonDecision::Approve;
    let ws = lifecycle::row(reach.db, "workstreams", workstream_id).await?.unwrap_or_default();
    let mut posted = None;
    if text(&ws, "pr_url").is_empty() {
        if approves {
            return Ok(Err(NO_CHANGE.into()));
        }
    } else {
        let change = match change_now(reach, workstream_id).await? {
            Ok(change) => change,
            Err(error) => return Ok(Err(format!("The change could not be read, so nothing is decided: {error}"))),
        };
        if let Some(why) = not_open(&change) {
            return Ok(Err(why.into()));
        }
        let head = change.get("headSha").and_then(Value::as_str);
        if let Some(refused) = moved_head(input.head.as_deref(), head).filter(|_| approves) {
            return Ok(Err(refused));
        }
        posted = match post(reach, &handoff, input, head).await? {
            Ok(posted) => Some(posted),
            Err(error) => return Ok(Err(error)),
        };
    }
    let _moving = Moving::hold(workstream_id);
    let Some(feedback) = record(reach, input, &handoff.id, actor_id).await? else { return Ok(Err(MOVED_ON.into())) };
    if let Err(err) = review::person_decided(reach, &ws, input).await {
        eprintln!("[server] could not add a person's review of {workstream_id} to the review log: {err:#}");
    }
    if !approves {
        if let Err(why) = review_handoffs::send_back(reach, workstream_id, &feedback).await? {
            review_handoffs::not_returned(reach.db, workstream_id, &why).await?;
            return Ok(Err(format!("The comments did not reach the engineer, so the change still waits for you: {why}")));
        }
    }
    Ok(Ok(answer(input, posted.as_ref(), false)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(decision: PersonDecision, head: &str, comments: Option<&str>) -> WorkstreamReview {
        WorkstreamReview { workstream_id: "ws".into(), decision, head: Some(head.into()), comments: comments.map(str::to_string) }
    }

    fn handoff(stage: ReviewStage, reviewed_head: &str, last: WorkstreamReview) -> Handoff {
        let last = Some(Decided { decision: last.decision, head: last.head, comments: last.comments });
        Handoff { id: "rhand".into(), run_id: "run".into(), round: 1, stage, reviewed_head: Some(reviewed_head.into()), waits: true, last }
    }

    #[test]
    fn a_repeat_is_the_same_decision_about_the_same_commit() {
        use PersonDecision::{Approve, RequestChanges};
        let approved = handoff(ReviewStage::Approved, "a1", input(Approve, "a1", Some("Fine")));
        assert!(approved.has(&input(Approve, "a1", None)), "an approval of a commit is one approval, whatever is said with it");
        assert!(!approved.has(&input(Approve, "b2", None)));
        assert!(!approved.has(&input(RequestChanges, "a1", Some("Fine"))));
        let returned = handoff(ReviewStage::Returned, "a1", input(RequestChanges, "a1", Some("Round it")));
        assert!(returned.has(&input(RequestChanges, "a1", Some("Round it"))));
        assert!(!returned.has(&input(RequestChanges, "a1", Some("Add tax"))));
        let undelivered = handoff(ReviewStage::NeedsPerson, "a1", input(RequestChanges, "a1", Some("Round it")));
        assert!(!undelivered.has(&input(RequestChanges, "a1", Some("Round it"))), "comments that did not reach the engineer are sent again");
    }

    #[test]
    fn only_the_commit_that_was_read_is_approved() {
        assert_eq!(moved_head(Some("a1"), Some("a1")), None);
        let refused = moved_head(Some("a1"), Some("b2")).unwrap();
        assert!(refused.contains("a1") && refused.contains("b2"), "{refused}");
        assert!(moved_head(Some("a1"), None).unwrap().contains("unknown"));
    }

    #[test]
    fn a_change_that_is_over_is_not_reviewed() {
        assert!(not_open(&json!({ "merged": true, "state": "closed" })).unwrap().contains("merged"));
        assert!(not_open(&json!({ "merged": false, "state": "closed" })).unwrap().contains("closed"));
        assert_eq!(not_open(&json!({ "merged": false, "state": "opened" })), None);
    }
}
