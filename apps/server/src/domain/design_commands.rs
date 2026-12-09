//! The design commands: `design.ticket.start`, `design.review.start`,
//! `design.stage.run`, `design.prototype.run`, `design.message.send`,
//! `design.design.pick` and `design.gate.decide`.

use std::path::Path;

use anyhow::Result;
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::commands::{CommandInput, DesignDesignPick, DesignGateDecide, DesignMessageSend, DesignPrototypeRun, DesignReviewStart, DesignStageRun, DesignTicketStart};
use autopilot_contracts::design_review::{design_skill_pack, design_skill_packs, DesignGate, DesignGateDecision, DesignStage};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::attachments::ImageInput;
use crate::domain::commands::{done, refused};
use crate::domain::design_artifacts::mode_label;
use crate::domain::design_grounding::ensure_design_grounding;
use crate::domain::design_handoff::{announce_design_approved, ApprovedBy};
use crate::domain::design_review::load_design_capabilities;
use crate::domain::design_stage::{
    approved_gate, decide_design_gate, has_active_turn, latest, review_value, row, run_design_stage, text, Execution, GateDecision, Outcome, StageOutcome,
    StageRequest,
};
use crate::domain::design_tickets::{ensure_design_ticket, normalize_design_intent, normalize_design_mode, set_design_ticket_status};
use crate::domain::hosted_commands::Reach;
use crate::domain::worker_hub::WorkerHub;
use crate::stream::publish_hint;

pub const COMMANDS: &[&str] =
    &["design.ticket.start", "design.review.start", "design.stage.run", "design.prototype.run", "design.message.send", "design.design.pick", "design.gate.decide"];

/// Where a design command queues its turn: this server's hub, whose computers the grounding collector captures on.
#[derive(Clone, Copy)]
pub struct Design<'a> {
    pub db: &'a PgPool,
    pub hub: &'a WorkerHub,
    pub data_dir: &'a Path,
}

impl<'a> Design<'a> {
    pub fn of(hub: &'a WorkerHub, data_dir: &'a Path) -> Design<'a> {
        Design { db: hub.db(), hub, data_dir }
    }

    /// `designStageExecution`: the queue with the current-product collector.
    fn queue(&self) -> Execution<'a> {
        Execution::Enqueue { collector: Some(self.hub), data_dir: self.data_dir }
    }
}

async fn hints(db: &PgPool, kinds: &[StreamHintKind]) -> sqlx::Result<()> {
    let mut conn = db.acquire().await?;
    for kind in kinds {
        publish_hint(&mut conn, *kind).await?;
    }
    Ok(())
}

/// `{ review, version }`, leaving out what is not there.
fn review_and_version(outcome: &StageOutcome) -> Value {
    let mut result = json!({});
    if let Some(review) = &outcome.review {
        result["review"] = review.clone();
    }
    if let Some(version) = &outcome.version {
        result["version"] = version.clone();
    }
    result
}

fn review_only(review: Option<Value>) -> Value {
    match review {
        Some(review) => json!({ "review": review }),
        None => json!({}),
    }
}

pub async fn execute(reach: &Reach<'_>, command: &CommandInput, actor_id: &str) -> Result<Value> {
    let Some(hub) = reach.hub else { return Ok(refused("This control plane does not hold the workers' connections")) };
    let design = Design::of(hub, reach.data_dir);
    let db = reach.db;
    Ok(match command {
        CommandInput::DesignTicketStart(input) => match start_design_ticket(&design, input).await? {
            Ok(outcome) => {
                hints(db, &[StreamHintKind::Board]).await?;
                done(review_and_version(&outcome))
            }
            Err(error) => refused(error),
        },
        CommandInput::DesignReviewStart(input) => match start_design_review(&design, input).await? {
            Ok(review) => {
                hints(db, &[StreamHintKind::Board]).await?;
                done(review_only(review))
            }
            Err(error) => refused(error),
        },
        CommandInput::DesignStageRun(input) => {
            let outcome = run_stage(&design, input).await?;
            if input.stage == DesignStage::Handoff && outcome.is_ok() {
                announce_design_approved(reach, &input.review_id, ApprovedBy::Design).await;
            }
            stage_answer(db, outcome).await?
        }
        CommandInput::DesignPrototypeRun(input) => stage_answer(db, run_design_prototype(&design, input).await?).await?,
        CommandInput::DesignMessageSend(input) => send_through_chat(hub, input).await?,
        CommandInput::DesignDesignPick(input) => match pick_design_option(&design, input, actor_id).await? {
            Ok(review) => {
                hints(db, &[StreamHintKind::Board, StreamHintKind::Projects]).await?;
                done(review_only(review))
            }
            Err(error) => refused(error),
        },
        CommandInput::DesignGateDecide(input) => {
            let answer = decide_gate(&design, input, actor_id).await?;
            // An approved G3 hands the spec off: the implementation ticket starts through the workflow.
            if input.gate == DesignGate::G3 && input.decision == DesignGateDecision::Approved && answer["ok"] == Value::Bool(true) {
                announce_design_approved(reach, &input.review_id, ApprovedBy::Design).await;
            }
            answer
        }
        _ => anyhow::bail!("not a design command"),
    })
}

/// A stage's answer: the board and projects re-read when it touched them.
async fn stage_answer(db: &PgPool, outcome: Result<StageOutcome, String>) -> Result<Value> {
    Ok(match outcome {
        Ok(outcome) => {
            if outcome.contacted_board {
                hints(db, &[StreamHintKind::Board, StreamHintKind::Projects]).await?;
            }
            done(review_and_version(&outcome))
        }
        Err(error) => refused(error),
    })
}

async fn run_stage(design: &Design<'_>, input: &DesignStageRun) -> Outcome {
    let mut request = StageRequest::new(&input.review_id, input.stage).choosing(input.harness.as_deref(), input.model.as_deref(), input.profile_id.as_deref());
    request.notes = input.notes.clone();
    request.count = input.count;
    run_design_stage(design.db, request, design.queue()).await
}

/// `design.message.send`: the design chat's `send`, without a request key.
async fn send_through_chat(hub: &WorkerHub, input: &DesignMessageSend) -> Result<Value> {
    let outgoing = crate::domain::chat_engine::Outgoing {
        text: input.text.clone(),
        attachments: input.attachments.iter().map(|attachment| json!({ "name": attachment.name, "mimeType": attachment.mime_type, "data": attachment.data })).collect(),
        interrupt: false,
        mode: None,
        adapter: input.harness.clone(),
        model: input.model.clone(),
        profile_id: input.profile_id.clone(),
        request_key: None,
        actor_id: "local-user".into(),
        ..Default::default()
    };
    Ok(match crate::domain::chat_engine::send_message(hub, ChatSurface::Design, &input.review_id, outgoing).await {
        Ok(result) => done(result),
        Err(err) => refused(err.to_string()),
    })
}

/// The design chat handler's `enqueue`: the reply runs the next stage (`sendDesignMessageNow`).
pub async fn send_from_chat(hub: &WorkerHub, data_dir: &Path, review_id: &str, text: &str, attachments: &[Value], choice: (Option<&str>, Option<&str>, Option<&str>)) -> Result<Result<Value, String>> {
    let text = js::trim(text);
    if text.is_empty() && attachments.is_empty() {
        return Ok(Err("Write a message first".into()));
    }
    let design = Design::of(hub, data_dir);
    let images = attachments
        .iter()
        .map(|attachment| ImageInput {
            name: attachment["name"].as_str().unwrap_or_default().to_string(),
            mime_type: attachment["mimeType"].as_str().unwrap_or_default().to_string(),
            data: attachment["data"].as_str().unwrap_or_default().to_string(),
        })
        .collect();
    Ok(match send_design_message(&design, review_id, text, images, choice).await? {
        Ok(outcome) => {
            if outcome.contacted_board {
                hints(design.db, &[StreamHintKind::Board, StreamHintKind::Projects]).await?;
            }
            Ok(review_and_version(&outcome))
        }
        Err(error) => Err(error),
    })
}

/// `sendDesignMessage`: the reply becomes the notes of the next meaningful stage.
async fn send_design_message(design: &Design<'_>, review_id: &str, text: &str, attachments: Vec<ImageInput>, choice: (Option<&str>, Option<&str>, Option<&str>)) -> Outcome {
    let Some(review) = review_value(design.db, review_id).await? else { return Ok(Err("Unknown design review".into())) };
    if review["status"] == "handed_off" {
        return Ok(Err("This design is handed off; start a new design to keep iterating.".into()));
    }
    if has_active_turn(design.db, review_id).await? {
        return Ok(Err("Wait for the design agent to finish before sending another message.".into()));
    }
    let awaiting = review["awaitingGate"].as_str();
    let gate_stage = awaiting.and_then(|gate| DesignStage::ALL.iter().copied().find(|stage| stage.gate().is_some_and(|own| own.as_str() == gate)));
    let next = review["nextStage"].as_str().and_then(|stage| DesignStage::ALL.iter().copied().find(|own| own.as_str() == stage));
    let stage = if awaiting == Some("g2") { Some(DesignStage::Directions) } else { gate_stage.or(next) };
    let Some(stage) = stage else { return Ok(Err("There is no design stage ready for a reply.".into())) };
    let (harness, model, profile_id) = choice;
    let mut request = StageRequest::new(review_id, stage).choosing(harness, model, profile_id);
    request.notes = text.to_string();
    request.attachments = attachments;
    run_design_stage(design.db, request, design.queue()).await
}

/// `startDesignTicket`: run the design ticket's next runnable stage.
pub async fn start_design_ticket(design: &Design<'_>, input: &DesignTicketStart) -> Outcome {
    let db = design.db;
    let Some(ticket) = row(db, "select * from project_tasks where id = $1", &input.task_id).await? else {
        return Ok(Err("Unknown design ticket".into()));
    };
    if js::to_string(ticket.get("kind")).unwrap_or_else(|| "feature".into()) != "design" {
        return Ok(Err("Only a design ticket can start the design loop.".into()));
    }
    match text(&ticket, "status").as_str() {
        "done" => return Ok(Err("This design ticket is already done.".into())),
        "cancelled" => return Ok(Err("Reopen this cancelled design ticket before starting it.".into())),
        _ => {}
    }
    let Some(feature_id) = js::to_string(ticket.get("design_for_task_id")) else {
        return Ok(Err("This design ticket is not linked to a feature ticket.".into()));
    };
    let existing = row(db, "select id from design_reviews where project_task_id = $1 order by updated_at desc limit 1", &text(&ticket, "id")).await?;
    let review_id = match existing {
        Some(existing) => text(&existing, "id"),
        None => {
            let ensured = json!({
                "featureTaskId": feature_id,
                "title": text(&ticket, "title"),
                "brief": text(&ticket, "objective"),
                "intent": normalize_design_intent(ticket.get("design_intent")),
                "mode": normalize_design_mode(ticket.get("design_mode")),
                "packId": js::to_string(ticket.get("design_pack_id")),
            });
            let answer = ensure_design_ticket(&mut *db.acquire().await?, &ensured, None).await?;
            match answer["reviewId"].as_str().filter(|_| answer["ok"] == true) {
                Some(id) => id.to_string(),
                None => return Ok(Err(js::to_string(answer.get("error")).unwrap_or_else(|| "The design review could not be created.".into()))),
            }
        }
    };
    let Some(review) = review_value(db, &review_id).await? else { return Ok(Err("The design review could not be read back".into())) };
    let task_id = text(&ticket, "id");
    if review["status"] == "handed_off" {
        set_design_ticket_status(&mut *db.acquire().await?, &task_id, "done").await?;
        return Ok(Err("This design ticket is already handed off and done.".into()));
    }
    if let Some(gate) = review["awaitingGate"].as_str() {
        set_design_ticket_status(&mut *db.acquire().await?, &task_id, "in_review").await?;
        return Ok(Err(format!("{} is pending on this design ticket. Decide the gate before starting the next stage.", gate.to_uppercase())));
    }
    let Some(stage) = review["nextStage"].as_str().and_then(|stage| DesignStage::ALL.iter().copied().find(|own| own.as_str() == stage)) else {
        return Ok(Err("No design stage is ready to run.".into()));
    };
    set_design_ticket_status(&mut *db.acquire().await?, &task_id, "in_progress").await?;
    let mut request = StageRequest::new(&review_id, stage).choosing(input.harness.as_deref(), None, None);
    request.notes = input.notes.clone();
    run_design_stage(db, request, design.queue()).await
}

/// `startDesignReview`: a feature's design ticket and review, grounded.
async fn start_design_review(design: &Design<'_>, input: &DesignReviewStart) -> Result<Result<Option<Value>, String>> {
    let db = design.db;
    if row(db, "select id from projects where id = $1", &input.project_id).await?.is_none() {
        return Ok(Err("Unknown project".into()));
    }
    let Some(task_id) = input.project_task_id.as_deref() else {
        return Ok(Err(
            "Design is feature-scoped now. Set Needs design on a feature ticket (or pass its projectTaskId) so the review is owned by a design ticket on the same board.".into(),
        ));
    };
    let ticket: Option<Option<String>> =
        sqlx::query_scalar("select kind from project_tasks where id = $1 and project_id = $2").bind(task_id).bind(&input.project_id).fetch_optional(db).await?;
    let Some(kind) = ticket else { return Ok(Err("The selected ticket does not belong to this project".into())) };
    if kind.as_deref().unwrap_or("feature") == "design" {
        if let Some(existing) = row(db, "select id from design_reviews where project_task_id = $1 order by updated_at desc limit 1", task_id).await? {
            return Ok(match review_value(db, &text(&existing, "id")).await? {
                Some(review) => Ok(Some(review)),
                None => Err("The design review could not be read back".into()),
            });
        }
    }
    let capabilities = load_design_capabilities(db, &input.project_id).await?;
    let mode = input.mode.as_str();
    let Some(offering) = capabilities.as_ref().and_then(|capabilities| capabilities.modes.iter().find(|entry| entry.id == input.mode)) else {
        return Ok(Err(format!("Unknown design output mode \"{mode}\"")));
    };
    if !offering.available {
        return Ok(Err(format!("Cannot start the design review: {}", offering.reason)));
    }
    let mut pack_id: Option<String> = None;
    if let Some(wanted) = &input.pack_id {
        let Some(pack) = design_skill_pack(Some(wanted)) else {
            let registered = design_skill_packs().iter().map(|pack| pack.id.as_str()).collect::<Vec<_>>().join(", ");
            return Ok(Err(format!("The design skill pack \"{wanted}\" is not registered. Registered packs: {registered}.")));
        };
        if !pack.modes.contains(&input.mode) {
            let modes = pack.modes.iter().map(|mode| mode.label()).collect::<Vec<_>>().join(" / ");
            return Ok(Err(format!("\"{}\" cannot produce {}. It supports {modes}.", pack.name, mode_label(mode))));
        }
        let pack_offering = capabilities.as_ref().and_then(|capabilities| capabilities.packs.iter().find(|entry| entry.id == pack.id));
        if !pack_offering.is_some_and(|offering| offering.available) {
            let reason = pack_offering.map_or("the pack is unavailable.", |offering| offering.reason.as_str());
            return Ok(Err(format!("Cannot start the design review with \"{}\": {reason}", pack.name)));
        }
        pack_id = Some(pack.id.clone());
    }
    let mut ensured = json!({
        "featureTaskId": task_id,
        "title": input.title,
        "brief": input.brief,
        "intent": input.intent.as_str(),
        "mode": mode,
        "packId": pack_id,
        "context": null,
    });
    if let Some(count) = input.design_count {
        ensured["count"] = json!(count);
    }
    let answer = ensure_design_ticket(&mut *db.acquire().await?, &ensured, None).await?;
    let Some(review_id) = answer["reviewId"].as_str().filter(|_| answer["ok"] == true).map(str::to_string) else {
        return Ok(Err(js::to_string(answer.get("error")).unwrap_or_else(|| "The design review could not be created.".into())));
    };
    ensure_design_grounding(db, &review_id, Some(design.hub)).await?;
    Ok(match review_value(db, &review_id).await? {
        Some(review) => Ok(Some(review)),
        None => Err("The design review could not be read back".into()),
    })
}

fn find<'a>(list: &'a Value, id: &str) -> Option<&'a Value> {
    list.as_array().and_then(|entries| entries.iter().find(|entry| entry["id"] == id))
}

fn trimmed_or(note: &str, fallback: String) -> String {
    match js::trim(note) {
        "" => fallback,
        trimmed => trimmed.to_string(),
    }
}

/// `pickDesignOption`: G2 on the picked design, its spec compiled here, and G3 pinning it.
async fn pick_design_option(design: &Design<'_>, input: &DesignDesignPick, actor_id: &str) -> Result<Result<Option<Value>, String>> {
    let db = design.db;
    let Some(review) = review_value(db, &input.review_id).await? else { return Ok(Err("Unknown design review".into())) };
    if review["status"] == "handed_off" {
        return Ok(Err("This design is already handed off.".into()));
    }
    if has_active_turn(db, &input.review_id).await? {
        return Ok(Err("Wait for the current design run before choosing.".into()));
    }
    let versions = review["versions"].as_array().cloned().unwrap_or_default();
    let Some(newest) = latest(&versions, "directions") else { return Ok(Err("There are no designs to choose from yet.".into())) };
    let option = find(&newest["artifact"]["options"], &input.option_id);
    let direction = find(&newest["artifact"]["directions"], &input.option_id);
    if option.is_none() && direction.is_none() {
        return Ok(Err(format!("\"{}\" is not one of the designs in the latest set.", input.option_id)));
    }
    let name = option.or(direction).and_then(|entry| entry["name"].as_str()).unwrap_or(&input.option_id).to_string();
    let gates = review["gates"].as_array().cloned().unwrap_or_default();
    let approved = approved_gate(&gates, "g2").is_some();
    if let Some(chosen) = review["chosenDirectionId"].as_str().filter(|chosen| approved && !chosen.is_empty() && *chosen != input.option_id) {
        return Ok(Err(format!("This design already has \"{chosen}\" chosen. Start a new design to try a different direction.")));
    }
    let note = js::trim(&input.note);
    if !approved {
        let decision = GateDecision {
            review_id: &input.review_id,
            gate: "g2",
            decision: "approved",
            version_id: newest["id"].as_str().unwrap_or_default(),
            direction_id: Some(&input.option_id),
            note: &trimmed_or(note, format!("Picked {name} in Design.")),
        };
        if let Err(error) = decide_design_gate(db, &decision, actor_id).await? {
            return Ok(Err(error));
        }
    }
    let mut request = StageRequest::new(&input.review_id, DesignStage::Spec).choosing(input.harness.as_deref(), input.model.as_deref(), input.profile_id.as_deref());
    request.notes = format!("Chosen design: {name}.{}", if note.is_empty() { String::new() } else { format!(" {note}") });
    let spec = match run_design_stage(db, request, Execution::Builtin).await? {
        Ok(spec) => spec,
        Err(error) => return Ok(Err(error)),
    };
    let Some(version_id) = spec.version.as_ref().and_then(|version| version["id"].as_str()).map(str::to_string) else {
        return Ok(Err("The chosen design could not be turned into a spec.".into()));
    };
    let decision = GateDecision {
        review_id: &input.review_id,
        gate: "g3",
        decision: "approved",
        version_id: &version_id,
        direction_id: None,
        note: &trimmed_or(note, format!("Hand off {name}.")),
    };
    decide_design_gate(db, &decision, actor_id).await
}

/// `runDesignPrototype`: G2 on the direction when it is not chosen yet, then a clickable spec.
async fn run_design_prototype(design: &Design<'_>, input: &DesignPrototypeRun) -> Outcome {
    let db = design.db;
    let Some(review) = review_value(db, &input.review_id).await? else { return Ok(Err("Unknown design review".into())) };
    if review["status"] == "handed_off" {
        return Ok(Err("This design is handed off; its prototype is pinned.".into()));
    }
    if review["mode"] != "html-prototype" {
        return Ok(Err(format!(
            "A clickable prototype requires the interactive HTML prototype design mode. This review uses {}; start a new design in that mode.",
            review["modeLabel"].as_str().unwrap_or_default()
        )));
    }
    let busy = review["executions"].as_array().into_iter().flatten().any(|job| job["status"] == "queued" || job["status"] == "running");
    if busy {
        return Ok(Err("Wait for the current design run before building a prototype.".into()));
    }
    let versions = review["versions"].as_array().cloned().unwrap_or_default();
    let Some(newest) = latest(&versions, "directions") else { return Ok(Err("There are no directions to prototype yet.".into())) };
    let Some(direction) = find(&newest["artifact"]["directions"], &input.direction_id) else {
        return Ok(Err(format!("\"{}\" is not a direction in the latest set.", input.direction_id)));
    };
    let name = direction["name"].as_str().unwrap_or_default().to_string();
    let gates = review["gates"].as_array().cloned().unwrap_or_default();
    let notes = js::trim(&input.notes);
    match approved_gate(&gates, "g2") {
        Some(g2) if g2["directionId"] != input.direction_id.as_str() => {
            return Ok(Err(format!(
                "G2 already chose \"{}\". A review has one chosen direction; start a new design to prototype another.",
                js::to_string(Some(&g2["directionId"])).unwrap_or_else(|| "null".into())
            )));
        }
        Some(_) => {}
        None => {
            let selection =
                review["session"]["selections"].as_array().and_then(|entries| entries.iter().find(|entry| entry["directionId"] == input.direction_id.as_str()));
            match selection {
                Some(selection) if selection["decision"] == "discard" => {
                    return Ok(Err("This direction was discarded. Keep it before building a prototype.".into()));
                }
                None => return Ok(Err("Keep this direction before building a prototype, so the carried-forward choice is explicit.".into())),
                Some(_) => {}
            }
            let decision = GateDecision {
                review_id: &input.review_id,
                gate: "g2",
                decision: "approved",
                version_id: newest["id"].as_str().unwrap_or_default(),
                direction_id: Some(&input.direction_id),
                note: &trimmed_or(notes, format!("Prototype for {name}.")),
            };
            if let Err(error) = decide_design_gate(db, &decision, "local-user").await? {
                return Ok(Err(error));
            }
        }
    }
    let mut request = StageRequest::new(&input.review_id, DesignStage::Spec).choosing(input.harness.as_deref(), input.model.as_deref(), input.profile_id.as_deref());
    request.notes = trimmed_or(notes, format!("Clickable prototype for {name}."));
    request.prototype = true;
    run_design_stage(db, request, design.queue()).await
}

/// `design.gate.decide`: the decision, then the stage it opens (or the rejected stage again).
async fn decide_gate(design: &Design<'_>, input: &DesignGateDecide, actor_id: &str) -> Result<Value> {
    let db = design.db;
    let decision = GateDecision {
        review_id: &input.review_id,
        gate: input.gate.as_str(),
        decision: input.decision.as_str(),
        version_id: &input.version_id,
        direction_id: input.direction_id.as_deref(),
        note: &input.note,
    };
    let mut review = match decide_design_gate(db, &decision, actor_id).await? {
        Ok(review) => review,
        Err(error) => return Ok(refused(error)),
    };
    let mut continuation_error: Option<String> = None;
    if let Some(decided) = review.clone().filter(|review| review["status"] != "handed_off") {
        let rejected = input.decision.as_str() == "rejected";
        let stage = if rejected {
            find(&decided["versions"], &input.version_id).and_then(|version| version["stage"].as_str()).map(str::to_string)
        } else {
            decided["nextStage"].as_str().map(str::to_string)
        };
        if let Some(stage) = stage.and_then(|stage| DesignStage::ALL.iter().copied().find(|own| own.as_str() == stage)) {
            let mut request = StageRequest::new(&input.review_id, stage).choosing(input.harness.as_deref(), input.model.as_deref(), input.profile_id.as_deref());
            request.notes = if rejected { input.note.clone() } else { String::new() };
            match run_design_stage(db, request, design.queue()).await? {
                Ok(continued) => review = continued.review,
                Err(error) => continuation_error = Some(error),
            }
        }
    }
    hints(db, &[StreamHintKind::Board]).await?;
    let mut result = review_only(review);
    if let Some(error) = continuation_error {
        result["continuationError"] = json!(error);
    }
    Ok(done(result))
}
