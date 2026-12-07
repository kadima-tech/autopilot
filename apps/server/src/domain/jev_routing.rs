//! The Jev routing key, a project's routing settings, choosing a task's
//! model with Jev and choosing a voice command's action. Port of
//! `apps/plugin-host/src/domain/jev-routing.ts`.

use autopilot_contracts::commands::ProjectRoutingSave;
use autopilot_contracts::harness::HarnessModel;
use autopilot_contracts::js;
use autopilot_contracts::schema::js_string_to_number;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::views::{project_harness_policy, InstallJevView, JevKeySource, JevRoutingView, ProjectRoutingView};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::domain::app_settings::effective_configuration;
use crate::domain::ids::new_id;
use crate::domain::projects::stored_configuration;

/// The `app_settings` key the install-wide key is saved under.
const INSTALL_KEY: &str = "jev:apiKey";
const MAX_KEY_CHARS: usize = 512;

const DEFAULT_JEV_ENDPOINT: &str = "https://thejevai.com/v1/systemone";
const DEFAULT_JEV_MODEL: &str = "typesafe/jev-1.14";
const DEFAULT_JEV_TIMEOUT_MS: i64 = 2_500;
const MIN_TIMEOUT_MS: f64 = 250.0;
const MAX_TIMEOUT_MS: f64 = 10_000.0;

/// The endpoint, model and timeout in force (`JEV_API_URL`, `JEV_MODEL`,
/// `JEV_TIMEOUT_MS`), without any credential.
fn resolve_jev_config() -> (String, String, i64) {
    let env = |name: &str| std::env::var(name).ok();
    let endpoint = env("JEV_API_URL").map_or_else(|| DEFAULT_JEV_ENDPOINT.to_string(), |value| js::trim(&value).to_string());
    let model = env("JEV_MODEL").map_or_else(|| DEFAULT_JEV_MODEL.to_string(), |value| js::trim(&value).to_string());
    let timeout = env("JEV_TIMEOUT_MS").map(|value| js_string_to_number(&value)).filter(|value| value.is_finite() && *value > 0.0);
    let timeout_ms = timeout.map_or(DEFAULT_JEV_TIMEOUT_MS, |value| value.round().clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS) as i64);
    let lower = endpoint.to_ascii_lowercase();
    let endpoint = if lower.starts_with("http://") || lower.starts_with("https://") { endpoint } else { DEFAULT_JEV_ENDPOINT.to_string() };
    let model = if model.is_empty() { DEFAULT_JEV_MODEL.to_string() } else { model };
    (endpoint, model, timeout_ms)
}

/// How a project's model routing is configured; never the key itself.
pub async fn project_routing_view(db: &PgPool, project_id: &str, configuration: &Value) -> ProjectRoutingView {
    let (endpoint, model, timeout_ms) = resolve_jev_config();
    let credential = load_jev_credential(db, project_id).await;
    ProjectRoutingView {
        auto_route_models: project_harness_policy(configuration).auto_route_models,
        jev: JevRoutingView { configured: credential.is_some(), source: credential.map(|credential| credential.source), model, endpoint, timeout_ms },
    }
}

/// Store or revoke a project's Jev key; an empty or missing key revokes it.
async fn save_jev_api_key(db: &PgPool, project_id: &str, api_key: Option<&str>) -> Result<(), &'static str> {
    let key = clean(api_key.map(|key| Value::String(key.to_string())).as_ref());
    let saved = if key.is_empty() {
        sqlx::query("delete from project_integrations where project_id = $1 and provider = 'jev'").bind(project_id).execute(db).await
    } else {
        sqlx::query(
            "insert into project_integrations (id, project_id, provider, name, enabled, config)
             values ($1,$2,'jev','Jev',true,$3::jsonb)
             on conflict (project_id, provider, name)
             do update set enabled = true, config = excluded.config, updated_at = now()",
        )
        .bind(new_id("int"))
        .bind(project_id)
        .bind(json!({ "apiKey": key }))
        .execute(db)
        .await
    };
    saved.map(|_| ()).map_err(|_| SAVE_FAILED)
}

/// `project.routing.save`: the model-routing switch and/or the project's Jev key.
pub async fn save_project_routing(db: &PgPool, input: &ProjectRoutingSave) -> anyhow::Result<Result<Value, String>> {
    let project_id = input.project_id.as_str();
    let Some(mut configuration) = stored_configuration(db, project_id).await? else { return Ok(Err("Unknown project".into())) };
    if let Some(auto) = input.auto_route_models {
        configuration.insert("autoRouteModels".to_string(), Value::Bool(auto));
        sqlx::query("update projects set configuration = $2::jsonb, updated_at = now() where id = $1")
            .bind(project_id)
            .bind(Value::Object(configuration.clone()))
            .execute(db)
            .await?;
    }
    if let Some(key) = &input.jev_api_key {
        if let Err(error) = save_jev_api_key(db, project_id, key.as_deref()).await {
            return Ok(Err(error.to_string()));
        }
    }
    crate::stream::publish_hint(&mut *db.acquire().await?, StreamHintKind::Projects).await?;
    let effective = Value::Object(effective_configuration(db, &Value::Object(configuration)).await?);
    Ok(Ok(json!({ "routing": project_routing_view(db, project_id, &effective).await })))
}

/// A key and where it came from. The key never leaves the server.
pub struct JevCredential {
    pub api_key: String,
    pub source: JevKeySource,
    pub integration_id: Option<String>,
}

fn clean(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(|text| js::truncate(js::trim(text), MAX_KEY_CHARS)).unwrap_or_default()
}

/// `config.apiKey ?? config.api_key`, from a config object or its JSON text.
fn key_from_config(value: Option<Value>) -> String {
    let config = value.as_ref().map_or(Value::Null, crate::db::stored_json);
    let Some(config) = config.as_object() else { return String::new() };
    clean(config.get("apiKey").filter(|value| !value.is_null()).or_else(|| config.get("api_key")))
}

/// The key saved for the whole install, if any. A failed read is "none".
async fn install_key(db: &PgPool) -> String {
    let row: Result<Option<Value>, _> =
        sqlx::query_scalar("select value from app_settings where key = $1").bind(INSTALL_KEY).fetch_optional(db).await;
    key_from_config(row.ok().flatten())
}

/// The project's key wins, then the one saved for the whole install, then
/// `JEV_API_KEY`. An empty `project_id` is a caller that spans projects.
pub async fn load_jev_credential(db: &PgPool, project_id: &str) -> Option<JevCredential> {
    if !project_id.is_empty() {
        // A credential read must not be why a task cannot start: a failure is "no key".
        let row: Option<(String, Value)> = sqlx::query_as(
            "select id, config from project_integrations
              where project_id = $1 and provider = 'jev' and enabled = true
              order by created_at asc limit 1",
        )
        .bind(project_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
        if let Some((id, config)) = row {
            let api_key = key_from_config(Some(config));
            if !api_key.is_empty() {
                return Some(JevCredential { api_key, source: JevKeySource::Project, integration_id: Some(id) });
            }
        }
    }
    let saved = install_key(db).await;
    if !saved.is_empty() {
        return Some(JevCredential { api_key: saved, source: JevKeySource::Install, integration_id: None });
    }
    let from_env = clean(std::env::var("JEV_API_KEY").ok().map(Value::String).as_ref());
    (!from_env.is_empty()).then_some(JevCredential { api_key: from_env, source: JevKeySource::Environment, integration_id: None })
}

/// What a failed save says; the key itself is never echoed.
const SAVE_FAILED: &str = "Could not save the Jev API key.";

/// Store or revoke the install-wide key. An empty or missing key revokes it.
pub async fn save_install_jev_api_key(db: &PgPool, api_key: Option<&str>) -> Result<(), &'static str> {
    let key = clean(api_key.map(|key| Value::String(key.to_string())).as_ref());
    let saved = if key.is_empty() {
        sqlx::query("delete from app_settings where key = $1").bind(INSTALL_KEY).execute(db).await
    } else {
        sqlx::query(
            "insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
             on conflict (key) do update set value = excluded.value, updated_at = now()",
        )
        .bind(INSTALL_KEY)
        .bind(serde_json::json!({ "apiKey": key }))
        .execute(db)
        .await
    };
    saved.map(|_| ()).map_err(|_| SAVE_FAILED)
}

/// `AppSettings.jev`: whether a key is available to callers that span projects. Never the key.
pub async fn install_jev_view(db: &PgPool) -> InstallJevView {
    let credential = load_jev_credential(db, "").await;
    InstallJevView {
        configured: credential.is_some(),
        source: credential.map(|credential| credential.source).filter(|source| *source != JevKeySource::Project),
    }
}

const JEV_MAX_CANDIDATES: usize = 60;
const MAX_PROMPT_CHARS: usize = 6_000;
const MAX_TEXT_CHARS: usize = 400;
const HARNESS_DEFAULT: &str = "; using the harness default.";
const INVALID_DECISION: &str = "Jev returned an invalid decision";
const TASK_KINDS: [&str; 7] = ["implementation", "debugging", "review", "refactor", "documentation", "investigation", "other"];

/// What a task's model is chosen for.
pub struct JevChoiceInput<'a> {
    pub credential: Option<&'a JevCredential>,
    pub adapter: &'a str,
    pub harness_name: &'a str,
    pub title: &'a str,
    pub objective: &'a str,
    pub prompt: &'a str,
    pub risk: &'a str,
    pub models: &'a [HarnessModel],
    pub stale: bool,
}

/// Jev's pick: the native model id, how sure it is and why, or why it gave none.
pub enum JevChoice {
    Chosen { model: String, confidence: Option<f64>, reason: String },
    Failed { reason: String },
}

fn clip(text: &str, max: usize) -> String {
    js::truncate(js::trim(text), max)
}

/// A request that produced no usable answers (`JevFailure`): the code, and a sentence that never contains the key.
pub struct JevFailure {
    pub code: &'static str,
    pub reason: String,
}

fn jev_failed(code: &'static str, reason: impl Into<String>) -> JevFailure {
    JevFailure { code, reason: reason.into() }
}

/// `askJev`: one decision request, the answers by question id, or why there are none.
async fn ask_jev(api_key: &str, state: &Value, questions: &Value) -> Result<Map<String, Value>, JevFailure> {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(reqwest::Client::new);
    let (endpoint, model, timeout_ms) = resolve_jev_config();
    let body = json!({ "model": model, "state": state, "questions": questions });
    let sent = CLIENT
        .post(&endpoint)
        .bearer_auth(api_key)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(body.to_string())
        .timeout(std::time::Duration::from_millis(timeout_ms as u64))
        .send()
        .await;
    let (status, text) = match sent {
        Ok(response) => {
            let status = response.status().as_u16();
            match response.text().await {
                Ok(text) => (status, text),
                Err(err) if err.is_timeout() => return Err(jev_failed("timeout", format!("Jev did not answer within {timeout_ms}ms"))),
                Err(_) => return Err(jev_failed("unreachable", "Jev could not be reached")),
            }
        }
        Err(err) if err.is_timeout() => return Err(jev_failed("timeout", format!("Jev did not answer within {timeout_ms}ms"))),
        Err(_) => return Err(jev_failed("unreachable", "Jev could not be reached")),
    };
    if !(200..300).contains(&status) {
        return Err(match status {
            401 | 403 => jev_failed("invalid_key", "Jev rejected the saved API key"),
            429 | 529 => jev_failed("rate_limited", format!("Jev is rate limiting this install (HTTP {status})")),
            _ => jev_failed("http_error", format!("Jev returned HTTP {status}")),
        });
    }
    let root = if text.is_empty() { None } else { serde_json::from_str::<Value>(&text).ok() };
    let Some(root) = root.and_then(|root| root.as_object().cloned()) else { return Err(jev_failed("invalid_response", "Jev returned an unreadable decision")) };
    let invalid = || jev_failed("invalid_response", INVALID_DECISION);
    if root.get("code").and_then(Value::as_f64).is_some_and(|code| code != 0.0) {
        return Err(invalid());
    }
    root.get("data")
        .and_then(|data| data.get("result"))
        .and_then(|result| result.get("answers"))
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(invalid)
}

/// One answer's choice and confidence; `None` when it is not a usable choice.
fn choice_of(answers: &Map<String, Value>, question: &str, max: usize) -> Option<(String, Option<f64>)> {
    let answer = answers.get(question)?.as_object()?;
    let choice = clip(answer.get("choice").and_then(Value::as_str).unwrap_or_default(), max);
    if answer.get("type").and_then(Value::as_str) != Some("choice") || choice.is_empty() {
        return None;
    }
    let confidence = answer.get("confidence").and_then(Value::as_f64).filter(|n| n.is_finite()).map(|n| n.clamp(0.0, 1.0));
    Some((choice, confidence))
}

/// `chooseModelWithJev`: Jev picks one model from the harness's live
/// catalog. Every failure is a readable reason, so the run records its fallback.
pub async fn choose_model_with_jev(input: &JevChoiceInput<'_>) -> JevChoice {
    let failed = |reason: String| JevChoice::Failed { reason };
    let Some(credential) = input.credential.filter(|credential| !credential.api_key.is_empty()) else {
        return failed("Jev is not configured for this project; using the harness default.".into());
    };
    if input.models.is_empty() {
        return failed(format!("Jev cannot choose a model because {} has no live model list; using the harness default.", input.adapter));
    }
    let default = input.models.iter().find(|model| model.default == Some(true));
    let ordered: Vec<&HarnessModel> = match default {
        Some(default) => std::iter::once(default).chain(input.models.iter().filter(|model| model.id != default.id)).collect(),
        None => input.models.iter().collect(),
    };
    let mut seen = std::collections::HashSet::new();
    let mut candidates: Vec<(String, String, Option<String>)> = Vec::new();
    for model in ordered {
        let id = clip(&model.id, 240);
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let label = clip(if model.label.is_empty() { &id } else { &model.label }, 160);
        let description = model.description.clone().flatten().filter(|text| !text.is_empty());
        candidates.push((id, label, description));
        if candidates.len() >= JEV_MAX_CANDIDATES {
            break;
        }
    }
    if candidates.is_empty() {
        return failed(format!("Jev cannot choose a model because {} has no usable model ids; using the harness default.", input.adapter));
    }
    let criteria: Map<String, Value> = candidates
        .iter()
        .map(|(id, label, description)| {
            let label = clip(label, 160);
            let description = description.as_deref().map(|text| clip(text, MAX_TEXT_CHARS)).unwrap_or_default();
            (id.clone(), json!(if description.is_empty() { label } else { format!("{label} — {description}") }))
        })
        .collect();
    let prompt = [input.prompt, input.objective, input.title].iter().map(|text| clip(text, MAX_PROMPT_CHARS)).find(|text| !text.is_empty()).unwrap_or_default();
    let state = json!({
        "prompt": prompt,
        "task": { "title": clip(input.title, MAX_TEXT_CHARS), "objective": clip(input.objective, MAX_PROMPT_CHARS), "risk": clip(input.risk, 40) },
        "harness": { "adapter": clip(input.adapter, 80), "name": clip(if input.harness_name.is_empty() { input.adapter } else { input.harness_name }, 120) },
        "candidates": candidates.iter().map(|(id, label, description)| {
            let mut candidate = json!({ "id": id, "label": label });
            if let Some(description) = description {
                candidate["description"] = json!(clip(description, MAX_TEXT_CHARS));
            }
            candidate
        }).collect::<Vec<_>>(),
    });
    let questions = json!({
        "model": {
            "type": "choice",
            "instructions": "Choose the one model best suited to complete this task on the active harness. The candidate keys are the only models the harness currently reports; pick exactly one key. Optimize for quality first, then context capacity and cost. Do not invent a model.",
            "criteria": criteria,
        },
        "task_kind": {
            "type": "choice",
            "instructions": "Classify the task so the routing record can explain the model choice. Pick exactly one kind.",
            "criteria": TASK_KINDS.iter().map(|kind| (kind.to_string(), json!(kind))).collect::<Map<_, _>>(),
        },
    });
    let answers = match ask_jev(&credential.api_key, &state, &questions).await {
        Ok(answers) => answers,
        Err(failure) => return failed(format!("{}{HARNESS_DEFAULT}", failure.reason)),
    };
    let Some((choice, confidence)) = choice_of(&answers, "model", 240) else {
        return failed(format!("{INVALID_DECISION}{HARNESS_DEFAULT}"));
    };
    let lower = choice.to_lowercase();
    let matched = candidates
        .iter()
        .find(|(id, _, _)| *id == choice)
        .or_else(|| candidates.iter().find(|(id, _, _)| id.to_lowercase() == lower))
        .or_else(|| candidates.iter().find(|(_, label, _)| label.to_lowercase() == lower));
    let Some((id, label, _)) = matched else {
        return failed(format!("Jev chose a model {} does not currently report; using the harness default.", input.adapter));
    };
    let kind = choice_of(&answers, "task_kind", 60).map(|(kind, _)| kind).filter(|kind| TASK_KINDS.contains(&kind.as_str())).unwrap_or_else(|| "other".into());
    let percent = confidence.map(|confidence| format!(" (confidence {}%)", (confidence * 100.0).round())).unwrap_or_default();
    let stale = if input.stale { " from a live list that may be stale" } else { "" };
    let label = if label.is_empty() { id } else { label };
    let displayed = if label == id { id.clone() } else { format!("{label} ({id})") };
    let kind = if kind == "other" { "general".to_string() } else { kind };
    JevChoice::Chosen { model: id.clone(), confidence, reason: format!("Jev chose {displayed} for a {kind} task{percent}{stale}.") }
}

/// Below this confidence a voice decision is not acted on; the agent answers instead.
const DEFAULT_JEV_VOICE_MIN_CONFIDENCE: f64 = 0.6;
/// The option a voice decision takes when the command needs reasoning or none of the others fits.
pub const JEV_VOICE_ESCALATE: &str = "escalate";
const JEV_MAX_REQUEST_BYTES: usize = 32 * 1024;
const VOICE_INSTRUCTIONS: &str = "The user spoke a command to an app that runs software projects. Choose the one option that does exactly what they asked. Choose \"escalate\" when the command needs reasoning, a longer answer, several steps, or when no option clearly fits. Never guess between similar options.";

/// One action Jev may choose for a voice command (`JevVoiceOption`): its key carries the ids the action needs.
pub struct JevVoiceOption {
    pub key: String,
    pub description: String,
}

/// `JevVoiceIntent`: the key Jev chose, or why it chose none, with how many options went and whether some were cut.
pub enum JevVoiceIntent {
    Chosen { choice: String, confidence: Option<f64>, offered: usize, trimmed: bool },
    Failed { failure: JevFailure, offered: Option<usize>, trimmed: Option<bool> },
}

/// `resolveJevVoiceMinConfidence`: `JEV_VOICE_MIN_CONFIDENCE` when it is a number from 0 to 1.
pub fn resolve_jev_voice_min_confidence() -> f64 {
    let raw = std::env::var("JEV_VOICE_MIN_CONFIDENCE").unwrap_or_default();
    let value = js_string_to_number(&raw);
    if !js::trim(&raw).is_empty() && value.is_finite() && (0.0..=1.0).contains(&value) {
        value
    } else {
        DEFAULT_JEV_VOICE_MIN_CONFIDENCE
    }
}

/// `jevVoiceRequest`: the state and question, cut to Jev's limits (60 options, 32 KiB) from the tail.
fn jev_voice_request(query: &str, state: &Map<String, Value>, options: &[JevVoiceOption]) -> (Value, Value, Vec<String>, bool) {
    let mut seen = std::collections::HashSet::from([JEV_VOICE_ESCALATE.to_string()]);
    let unique: Vec<&JevVoiceOption> = options.iter().filter(|option| !option.key.is_empty() && seen.insert(option.key.clone())).collect();
    let mut kept: Vec<&JevVoiceOption> = unique.iter().copied().take(JEV_MAX_CANDIDATES - 1).collect();
    let mut state = state.clone();
    state.insert("query".into(), json!(clip(query, MAX_PROMPT_CHARS)));
    let state = Value::Object(state);
    let escalate = JevVoiceOption { key: JEV_VOICE_ESCALATE.into(), description: "Needs reasoning, a longer answer, or none of these fits.".into() };
    let build = |kept: &[&JevVoiceOption]| {
        let criteria: Map<String, Value> =
            kept.iter().copied().chain(std::iter::once(&escalate)).map(|option| (option.key.clone(), json!(clip(&option.description, MAX_TEXT_CHARS)))).collect();
        json!({ "intent": { "type": "choice", "instructions": VOICE_INSTRUCTIONS, "criteria": criteria } })
    };
    let size = |kept: &[&JevVoiceOption]| js::stringify(&json!({ "model": DEFAULT_JEV_MODEL, "state": state, "questions": build(kept) })).len();
    // The model name in the real request may be longer than the default's; the margin covers it.
    while !kept.is_empty() && size(&kept) > JEV_MAX_REQUEST_BYTES - 256 {
        kept.pop();
    }
    let offered = kept.iter().map(|option| option.key.clone()).chain(std::iter::once(JEV_VOICE_ESCALATE.to_string())).collect();
    let trimmed = kept.len() < unique.len();
    let questions = build(&kept);
    (state, questions, offered, trimmed)
}

/// `chooseVoiceIntentWithJev`: which one of the offered actions a spoken
/// command means. Whether its confidence is enough is the caller's decision.
pub async fn choose_voice_intent_with_jev(credential: Option<&JevCredential>, query: &str, state: &Map<String, Value>, options: &[JevVoiceOption]) -> JevVoiceIntent {
    let Some(credential) = credential.filter(|credential| !credential.api_key.is_empty()) else {
        return JevVoiceIntent::Failed { failure: jev_failed("unconfigured", "Jev is not configured for this install"), offered: None, trimmed: None };
    };
    let (state, questions, offered, trimmed) = jev_voice_request(query, state, options);
    let failed = |failure: JevFailure| JevVoiceIntent::Failed { failure, offered: Some(offered.len()), trimmed: Some(trimmed) };
    let answers = match ask_jev(&credential.api_key, &state, &questions).await {
        Ok(answers) => answers,
        Err(failure) => return failed(failure),
    };
    let Some((choice, confidence)) = choice_of(&answers, "intent", 600) else { return failed(jev_failed("invalid_response", INVALID_DECISION)) };
    if !offered.contains(&choice) {
        return failed(jev_failed("unsupported", "Jev chose an action that was not offered"));
    }
    JevVoiceIntent::Chosen { choice, confidence, offered: offered.len(), trimmed }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_key_is_read_from_either_spelling_and_trimmed() {
        assert_eq!(key_from_config(Some(json!({ "apiKey": "  k1 " }))), "k1");
        assert_eq!(key_from_config(Some(json!({ "api_key": "k2" }))), "k2");
        assert_eq!(key_from_config(Some(json!({ "apiKey": 5, "api_key": "k3" }))), "", "a present apiKey wins, as `??` does");
        assert_eq!(key_from_config(Some(json!("{\"apiKey\":\"k4\"}"))), "k4");
        assert_eq!(key_from_config(None), "");
    }

    #[test]
    fn a_voice_request_offers_escalation_last_and_drops_repeats() {
        let options = [
            JevVoiceOption { key: "show:board".into(), description: " Open the board. ".into() },
            JevVoiceOption { key: "show:board".into(), description: "again".into() },
            JevVoiceOption { key: JEV_VOICE_ESCALATE.into(), description: "mine".into() },
        ];
        let (state, questions, offered, trimmed) = jev_voice_request(" open the board ", &Map::new(), &options);
        assert_eq!(state["query"], "open the board");
        assert_eq!(offered, vec!["show:board".to_string(), JEV_VOICE_ESCALATE.to_string()]);
        assert!(!trimmed);
        assert_eq!(questions["intent"]["criteria"]["show:board"], "Open the board.");
    }
}
