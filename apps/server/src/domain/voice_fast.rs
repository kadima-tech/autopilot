//! The fast path of a voice message: what can be answered without the
//! harness agent. Port of `apps/api/src/domain/voice-fast.ts`. The app
//! answers the exact commands itself and never sends them; tier 0 here is the
//! yes or no to a pending confirmation, tier 1 one Jev decision among the
//! options built here. Nothing here writes: `voice.rs` carries out the action
//! that was chosen and records the turn.

use std::collections::HashMap;

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::voice::{voice_sentence, VoiceScreen, VOICE_FILLER, VOICE_PENDING_SPOKEN, VOICE_VIEW_SYNONYMS};
use autopilot_contracts::workspace::ViewPlacement;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::domain::jev_routing::JevVoiceOption;
use crate::domain::voice::{self, PendingItem};

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\'', '’'], "")
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

fn compact(text: &str) -> String {
    text.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

fn starts(word: &str, prefix: &str) -> bool {
    js::length(prefix) > 3 && word.starts_with(prefix)
}

/// `voiceMatchScore`: how well a spoken reference names an item, 0 to 1. A
/// tracker identifier said in any form is exact; otherwise the share of the
/// reference's words found in the title.
pub fn voice_match_score(query: &str, identifier: Option<&str>, title: &str) -> f64 {
    let identifier = compact(identifier.unwrap_or_default());
    if !identifier.is_empty() && compact(query).contains(&identifier) {
        return 1.0;
    }
    let wanted = words(query);
    let titled = words(title);
    if wanted.is_empty() || titled.is_empty() {
        return 0.0;
    }
    let hits = wanted.iter().filter(|word| titled.iter().any(|candidate| candidate == *word || starts(candidate, word))).count();
    let share = hits as f64 / wanted.len() as f64;
    if compact(title).contains(&compact(query)) {
        share.max(0.9)
    } else {
        share * 0.8
    }
}

const SMALL_WORDS: [&str; 17] = ["the", "and", "for", "from", "with", "that", "this", "into", "a", "an", "of", "to", "in", "on", "as", "is", "it"];

/// `mentionScore`: how much of an item's title a whole utterance mentions, 0 to 0.9.
fn mention_score(utterance: &[String], title: &str) -> f64 {
    let named: Vec<String> = words(title).into_iter().filter(|word| !SMALL_WORDS.contains(&word.as_str())).collect();
    if named.is_empty() {
        return 0.0;
    }
    let hits = named.iter().filter(|word| utterance.iter().any(|said| said == *word || starts(word, said))).count();
    hits as f64 / named.len() as f64 * 0.9
}

/// `voiceUtterance`: what was said, lower-cased, without punctuation or filler.
fn voice_utterance(text: &str) -> String {
    let lowered = text.to_lowercase().replace("thank you", " ");
    words(&lowered).into_iter().filter(|word| !VOICE_FILLER.contains(&word.as_str())).collect::<Vec<_>>().join(" ")
}

const VOICE_YES: [&str; 8] = ["yes", "yeah", "yep", "do it", "go ahead", "confirm", "approve", "sure"];
const VOICE_NO: [&str; 8] = ["no", "nope", "dont", "do not", "cancel that", "stop", "never mind", "nevermind"];

/// `voiceConfirmationReply`: "yes" or "no" when the whole utterance is one of the listed answers.
pub fn voice_confirmation_reply(text: &str) -> Option<&'static str> {
    let said = voice_utterance(text);
    if VOICE_YES.contains(&said.as_str()) {
        Some("yes")
    } else if VOICE_NO.contains(&said.as_str()) {
        Some("no")
    } else {
        None
    }
}

/// A project, ticket or workstream the user may be talking about.
#[derive(Clone)]
pub struct VoiceItem {
    pub kind: &'static str,
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    pub title: String,
    pub identifier: Option<String>,
    pub status: String,
    pub running: bool,
}

#[derive(Clone)]
pub struct VoiceCandidate {
    pub item: VoiceItem,
    pub score: f64,
}

/// What a fast tier does. A changing tool is always called without a confirmation key, so it only asks.
#[derive(Clone)]
pub enum VoiceAction {
    Show { target: Value, reason: String },
    Pending,
    Status(VoiceItem),
    InstructPm { project_id: String },
    Tool { tool: &'static str, input: Value },
}

/// What a message is answered from. The lists are read once, and only when a tier needs them.
pub struct VoiceScene<'a> {
    db: &'a PgPool,
    pub text: String,
    pub view: Option<Value>,
    pub projects: Vec<(String, String)>,
    overview: OnceCell<Value>,
    items: OnceCell<Vec<VoiceItem>>,
    pending: OnceCell<Vec<PendingItem>>,
    screens: OnceCell<Vec<VoiceScreen>>,
}

impl<'a> VoiceScene<'a> {
    pub fn new(db: &'a PgPool, text: &str, view: Option<Value>, projects: Vec<(String, String)>) -> Self {
        VoiceScene { db, text: text.to_string(), view, projects, overview: OnceCell::new(), items: OnceCell::new(), pending: OnceCell::new(), screens: OnceCell::new() }
    }

    pub async fn overview(&self) -> Result<&Value> {
        self.overview.get_or_try_init(|| crate::domain::supervisor::overview(self.db)).await
    }

    pub async fn items(&self) -> Result<&Vec<VoiceItem>> {
        self.items.get_or_try_init(|| load_voice_items(self.db, &self.projects)).await
    }

    pub async fn pending(&self) -> Result<&Vec<PendingItem>> {
        self.pending.get_or_try_init(|| voice::list_voice_pending(self.db, None)).await
    }

    pub async fn screens(&self) -> Result<&Vec<VoiceScreen>> {
        self.screens.get_or_try_init(|| voice::load_voice_screens(self.db)).await
    }

    fn view_field(&self, key: &str) -> Option<&str> {
        self.view.as_ref().and_then(|view| view.get(key)).and_then(Value::as_str)
    }
}

const ITEM_LIMIT: i64 = 5000;

/// A ticket row: id, project, title, external identifier, status.
type TaskRow = (String, String, Option<String>, Option<String>, Option<String>);
/// A workstream row: id, project, title, status, whether a run is live.
type WorkstreamRow = (String, String, Option<String>, Option<String>, bool);

async fn load_voice_items(db: &PgPool, projects: &[(String, String)]) -> Result<Vec<VoiceItem>> {
    let name = |id: &str| projects.iter().find(|(project, _)| project == id).map(|(_, name)| name.clone());
    let tasks: Vec<TaskRow> = sqlx::query_as(
        "select id,project_id,title,external_identifier,status from project_tasks where ignored_at is null and owner_profile_id=$2 order by created_at desc limit $1",
    )
    .bind(ITEM_LIMIT)
    .bind(crate::domain::supervisor::SUPERVISOR_PROFILE)
    .fetch_all(db)
    .await?;
    let workstreams: Vec<WorkstreamRow> = sqlx::query_as(
        "select w.id,w.project_id,w.title,w.status,
            exists(select 1 from runs r where r.workstream_id=w.id and r.status in ('queued','leased','running','recovering','pending_approval')) as running
           from workstreams w where not w.archived and w.owner_profile_id=$2 order by w.updated_at desc limit $1",
    )
    .bind(ITEM_LIMIT)
    .bind(crate::domain::supervisor::SUPERVISOR_PROFILE)
    .fetch_all(db)
    .await?;
    let mut items: Vec<VoiceItem> = projects
        .iter()
        .map(|(id, title)| VoiceItem {
            kind: "project",
            id: id.clone(),
            project_id: id.clone(),
            project_name: title.clone(),
            title: title.clone(),
            identifier: None,
            status: String::new(),
            running: false,
        })
        .collect();
    for (id, project_id, title, identifier, status) in tasks {
        if let Some(project_name) = name(&project_id) {
            let identifier = identifier.filter(|identifier| !identifier.is_empty());
            items.push(VoiceItem { kind: "task", id, project_id, project_name, title: title.unwrap_or_default(), identifier, status: status.unwrap_or_default(), running: false });
        }
    }
    for (id, project_id, title, status, running) in workstreams {
        if let Some(project_name) = name(&project_id) {
            items.push(VoiceItem { kind: "workstream", id, project_id, project_name, title: title.unwrap_or_default(), identifier: None, status: status.unwrap_or_default(), running });
        }
    }
    Ok(items)
}

const CANDIDATE_LIMIT: usize = 8;

/// `voiceCandidates`: the items an utterance most plausibly names, best first.
pub fn voice_candidates(text: &str, items: &[VoiceItem]) -> Vec<VoiceCandidate> {
    let said = words(text);
    let mut candidates: Vec<VoiceCandidate> = items
        .iter()
        .map(|item| VoiceCandidate { item: item.clone(), score: voice_match_score(text, item.identifier.as_deref(), &item.title).max(mention_score(&said, &item.title)) })
        .filter(|candidate| candidate.score > 0.2)
        .collect();
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| js::length(&a.item.title).cmp(&js::length(&b.item.title))));
    candidates.truncate(CANDIDATE_LIMIT);
    candidates
}

pub fn voice_item_target(item: &VoiceItem) -> Value {
    match item.kind {
        "project" => json!({ "kind": "project", "projectId": item.id }),
        "task" => json!({ "kind": "task", "projectId": item.project_id, "taskId": item.id }),
        _ => json!({ "kind": "workstream", "projectId": item.project_id, "workstreamId": item.id }),
    }
}

fn item_name(item: &VoiceItem) -> String {
    match item.kind {
        "project" => format!("the project {}", item.title),
        "task" => format!("the ticket {} in {}", voice::spoken_ticket(item.identifier.as_ref().map(|id| json!(id)).as_ref(), Some(&json!(item.title))), item.project_name),
        _ => format!("workstream \"{}\" in {}", item.title, item.project_name),
    }
}

/// `currentProject`: the project a bare "the board" means: the one on screen, else the only one.
fn current_project(scene: &VoiceScene<'_>) -> Option<String> {
    if let Some(shown) = scene.view_field("projectId").filter(|shown| scene.projects.iter().any(|(id, _)| id == shown)) {
        return Some(shown.to_string());
    }
    (scene.projects.len() == 1).then(|| scene.projects[0].0.clone())
}

/// `spokenScreen`.
pub fn spoken_screen(screens: &[VoiceScreen], target: &Value) -> String {
    let screen = screens.iter().find(|candidate| Some(candidate.id.as_str()) == target.get("screen").and_then(Value::as_str));
    let tab = screen.and_then(|screen| screen.tabs.iter().find(|candidate| Some(candidate.id.as_str()) == target.get("tab").and_then(Value::as_str)));
    let title = screen.map_or("that view", |screen| screen.title.as_str());
    match tab {
        Some(tab) => voice_sentence("tab", &[("tab", &tab.title), ("screen", title)]),
        None => voice_sentence("view", &[("screen", title)]),
    }
}

const PENDING_LIMIT: usize = 8;
const PROJECT_LIMIT: usize = 6;
const TARGET_KEYS: [&str; 10] = ["kind", "projectId", "taskId", "workstreamId", "conversationId", "actionId", "approvalId", "section", "screen", "tab"];

fn target_key(target: &Value) -> String {
    TARGET_KEYS.iter().filter_map(|key| target.get(*key).and_then(Value::as_str).filter(|text| !text.is_empty())).collect::<Vec<_>>().join(":")
}

/// `bare`: one sentence without its closing full stop, so it reads inside another.
fn bare(sentence: &str) -> &str {
    sentence.trim_end_matches(|c: char| c == '.' || js::is_whitespace(c))
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

fn synonyms(screen: &str) -> &'static [&'static str] {
    VOICE_VIEW_SYNONYMS.iter().find(|(id, _)| *id == screen).map_or(&[], |(_, names)| names)
}

/// What a fast tier may choose for one message (`voiceOptions`).
pub struct VoiceOptions {
    pub options: Vec<JevVoiceOption>,
    pub actions: HashMap<String, VoiceAction>,
    pub state: Map<String, Value>,
    pub candidates: Vec<VoiceCandidate>,
}

impl VoiceOptions {
    fn offer(&mut self, key: String, description: String, action: VoiceAction) {
        if self.actions.contains_key(&key) {
            return;
        }
        self.actions.insert(key.clone(), action);
        self.options.push(JevVoiceOption { key, description });
    }

    fn offer_show(&mut self, target: Value, description: String, reason: &str) {
        self.offer(format!("show:{}", target_key(&target)), description, VoiceAction::Show { target, reason: reason.to_string() });
    }

    fn offer_item(&mut self, item: &VoiceItem) {
        let name = item_name(item);
        self.offer_show(voice_item_target(item), format!("Open {name}."), "What you asked about");
        self.offer(format!("answer:status:{}:{}", item.kind, item.id), format!("Say the status of {name}."), VoiceAction::Status(item.clone()));
        if item.kind == "task" {
            self.offer(
                format!("tool:start_work:{}", item.id),
                format!("Start work on {name}."),
                VoiceAction::Tool { tool: "start_work", input: json!({ "projectId": item.project_id, "taskId": item.id }) },
            );
        }
        if item.kind == "workstream" && item.running {
            self.offer(
                format!("tool:stop_work:{}", item.id),
                format!("Stop the running work on {name}."),
                VoiceAction::Tool { tool: "stop_work", input: json!({ "workstreamId": item.id }) },
            );
        }
    }

    fn offer_pm(&mut self, id: &str, name: &str) {
        self.offer(
            format!("tool:instruct_pm:{id}"),
            format!("Send what the user said to the project manager of {name}, as an instruction to plan, prioritise, create or change tickets."),
            VoiceAction::InstructPm { project_id: id.to_string() },
        );
    }

    fn offer_tabs(&mut self, screen: &VoiceScreen, place: &str) {
        for tab in &screen.tabs {
            self.offer_show(
                json!({ "kind": "view", "screen": screen.id, "tab": tab.id }),
                format!("Open the {} tab of the {} view{place}.", tab.title, screen.title),
                &format!("The {} tab", tab.title),
            );
        }
    }
}

/// `voiceOptions`: every action Jev may choose for this message, most
/// relevant first. A key carries its ids, and `actions` is the only way a
/// chosen key becomes an action, so Jev cannot name something not offered.
pub fn voice_options(scene: &VoiceScene<'_>, items: &[VoiceItem], pending: &[PendingItem], overview: &Value, screens: &[VoiceScreen]) -> VoiceOptions {
    let mut out = VoiceOptions { options: Vec::new(), actions: HashMap::new(), state: Map::new(), candidates: Vec::new() };
    let candidates = voice_candidates(&scene.text, items);
    let current_id = current_project(scene);
    let current = scene.projects.iter().find(|(id, _)| Some(id) == current_id.as_ref());
    let views: Vec<&VoiceScreen> = screens.iter().filter(|screen| screen.placement == ViewPlacement::Main).collect();
    let shown = views.iter().copied().find(|screen| Some(screen.id.as_str()) == scene.view_field("screen"));

    // First, so the cut to Jev's option limit never drops a view.
    for screen in &views {
        let names = synonyms(&screen.id);
        let also = if names.is_empty() { String::new() } else { format!(" (also called {})", names.join(", ")) };
        let about = bare(&screen.description);
        let about = if about.is_empty() { String::new() } else { format!(": {}", lower_first(about)) };
        out.offer_show(json!({ "kind": "view", "screen": screen.id }), format!("Open the {} view{also}{about}.", screen.title), &format!("The {} view", screen.title));
    }
    let viewed = items.iter().find(|item| {
        (item.kind == "workstream" && Some(item.id.as_str()) == scene.view_field("workstreamId")) || (item.kind == "task" && Some(item.id.as_str()) == scene.view_field("taskId"))
    });

    out.offer("answer:pending".into(), "Say what is waiting on the user: approvals, proposed decisions, requested settings and blocked or failed work.".into(), VoiceAction::Pending);
    out.offer_show(json!({ "kind": "needs-you" }), "Open the list of everything that needs the user.".into(), "What needs you");
    if let Some(item) = viewed {
        out.offer_item(item);
    }
    if let Some((id, name)) = current {
        out.offer_show(json!({ "kind": "board", "projectId": id }), format!("Open the board of {name}, the project on screen."), "The board you asked for");
        out.offer_show(json!({ "kind": "notes", "projectId": id }), format!("Open the notes of {name}."), "The notes you asked for");
        out.offer_pm(id, name);
    }
    if let Some(screen) = shown {
        out.offer_tabs(screen, ", which is on screen");
    }
    for candidate in &candidates {
        out.offer_item(&candidate.item);
    }
    for item in pending.iter().take(PENDING_LIMIT) {
        let about = bare(&item.description).to_string();
        out.offer_show(item.target.clone(), format!("Open this waiting item: {about}."), "Waiting on you");
        let kind = item.target.get("kind").and_then(Value::as_str);
        if kind != Some("approval") && kind != Some("decision") {
            continue;
        }
        for decision in ["approve", "reject"] {
            out.offer(
                format!("tool:decide:{decision}:{}", target_key(&item.target)),
                format!("{} this: {about}.", if decision == "approve" { "Approve" } else { "Reject" }),
                VoiceAction::Tool { tool: "decide", input: json!({ "target": item.target, "decision": decision }) },
            );
        }
    }
    let named: Vec<&str> = candidates.iter().filter(|candidate| candidate.item.kind == "project").map(|candidate| candidate.item.id.as_str()).collect();
    let plausible = scene
        .projects
        .iter()
        .filter(|(id, _)| named.contains(&id.as_str()))
        .chain(scene.projects.iter().filter(|(id, _)| !named.contains(&id.as_str())))
        .take(PROJECT_LIMIT);
    for (id, name) in plausible {
        out.offer_pm(id, name);
        out.offer_show(json!({ "kind": "project", "projectId": id }), format!("Open the project {name}."), "The project you asked for");
        out.offer_show(json!({ "kind": "board", "projectId": id }), format!("Open the board of {name}."), "The board you asked for");
    }
    out.offer_show(json!({ "kind": "settings" }), "Open the app's settings.".into(), "The settings");
    out.offer_show(json!({ "kind": "settings-section", "section": "voice" }), "Open the voice settings.".into(), "The voice settings");
    out.offer_show(json!({ "kind": "head-of-product" }), "Open the Head of Product, who reports across every project.".into(), "The Head of Product");
    for screen in &views {
        if shown.is_none_or(|shown| shown.id != screen.id) {
            out.offer_tabs(screen, "");
        }
    }

    let screen_state = scene.view.as_ref().map(|view| {
        json!({
            "name": view.get("screen"),
            "tab": view.get("tab").cloned().unwrap_or(Value::Null),
            "project": current.map(|(_, name)| json!(name)).unwrap_or(Value::Null),
            "showing": viewed.map(|item| json!(item_name(item))).unwrap_or(Value::Null),
        })
    });
    out.state.insert("screen".into(), screen_state.unwrap_or(Value::Null));
    let projects: Vec<Value> = overview["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .take(20)
        .map(|project| json!({ "name": project["name"], "stage": project["stage"], "conditions": project["conditions"], "activeWork": project["activeWork"] }))
        .collect();
    out.state.insert("projects".into(), Value::Array(projects));
    out.state.insert("waiting".into(), json!(pending.iter().take(PENDING_LIMIT).map(|item| item.description.clone()).collect::<Vec<_>>()));
    out.state.insert(
        "matches".into(),
        json!(candidates
            .iter()
            .map(|candidate| json!({ "kind": candidate.item.kind, "name": item_name(&candidate.item), "status": candidate.item.status, "score": two_places(candidate.score) }))
            .collect::<Vec<_>>()),
    );
    out.candidates = candidates;
    out
}

/// `Number(score.toFixed(2))`.
fn two_places(score: f64) -> f64 {
    format!("{score:.2}").parse().unwrap_or(score)
}

/// `voiceHint`: the candidates as the agent is told about them when a fast tier hands the message on.
pub fn voice_hint(candidates: &[VoiceCandidate]) -> Vec<Value> {
    candidates
        .iter()
        .map(|VoiceCandidate { item, score }| {
            json!({
                "kind": item.kind, "title": item.title, "identifier": item.identifier, "projectName": item.project_name, "status": item.status,
                "score": two_places(*score), "target": voice_item_target(item),
            })
        })
        .collect()
}

/// `spokenPending`: how many things wait, then the newest few.
pub fn spoken_pending(items: &[PendingItem]) -> String {
    if items.is_empty() {
        return voice_sentence("pending-none", &[]);
    }
    let count = items.len().to_string();
    let mut said = vec![if items.len() == 1 { voice_sentence("pending-one", &[]) } else { voice_sentence("pending-many", &[("count", &count)]) }];
    said.extend(items.iter().take(VOICE_PENDING_SPOKEN).map(|item| item.description.clone()));
    if items.len() > VOICE_PENDING_SPOKEN {
        said.push(voice_sentence("pending-more", &[("count", &(items.len() - VOICE_PENDING_SPOKEN).to_string())]));
    }
    said.join(" ")
}

/// `spokenShow`: what is said when the app is pointed at `target`.
pub fn spoken_show(target: &Value, description: &str) -> String {
    match target.get("kind").and_then(Value::as_str) {
        Some("approval" | "decision") => description.to_string(),
        Some("needs-you") => "Showing what needs you.".into(),
        _ => format!("Showing {}", lower_first(description)),
    }
}

/// `spokenProjectStatus`: one project's conditions and how much is running.
pub fn spoken_project_status(project: &Value) -> String {
    let active = project["activeWork"].as_i64().unwrap_or(0);
    let work = match active {
        0 => "Nothing is running".to_string(),
        1 => "1 workstream is active".to_string(),
        n => format!("{n} workstreams are active"),
    };
    let conditions: Vec<String> = project["conditions"].as_array().into_iter().flatten().map(|condition| js::to_string(Some(condition)).unwrap_or_default()).collect();
    format!("{}: {}. {work}.", js::to_string(project.get("name")).unwrap_or_default(), conditions.join(", ").replace('_', " "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identifier_said_any_way_is_exact() {
        assert_eq!(voice_match_score("open cor 4262", Some("COR-4262"), "Fix it"), 1.0);
        assert_eq!(voice_match_score("login page", None, "Fix the login page"), 1.0);
        assert_eq!(voice_match_score("login pa", None, "Fix the login page"), 0.9);
        assert!((voice_match_score("login button", None, "Fix the login page") - 0.4).abs() < 1e-9);
    }

    #[test]
    fn only_a_whole_answer_confirms() {
        assert_eq!(voice_confirmation_reply("Okay, yes please."), Some("yes"));
        assert_eq!(voice_confirmation_reply("Don't"), Some("no"));
        assert_eq!(voice_confirmation_reply("yes, and start the other one"), None);
        assert_eq!(voice_confirmation_reply("Thank you, go ahead"), Some("yes"));
    }

    #[test]
    fn a_target_key_joins_its_ids() {
        assert_eq!(target_key(&json!({ "kind": "board", "projectId": "p1" })), "board:p1");
        assert_eq!(bare("It waits. "), "It waits");
        assert_eq!(spoken_show(&json!({ "kind": "project" }), "The project X."), "Showing the project X.");
    }
}
