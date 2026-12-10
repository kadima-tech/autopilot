use std::path::Path;

use autopilot_contracts::harness::{HarnessModel, HarnessModelCatalog, HarnessModelStatus};
use autopilot_worker_kit::env::raw_var;
use autopilot_worker_kit::models::{dedupe, from_id, ModelProbe};
use serde_json::{json, Map, Value};

pub const DEFAULT_BASE: &str = "http://127.0.0.1:11434/v1";

const PROVIDER: &str = "ollama";

const CONTEXT_TOKENS: u64 = 65536;
const OUTPUT_TOKENS: u64 = 8192;

pub struct LocalModel {
    pub model: String,
    pub model_id: String,
    pub base_url: String,
}

pub fn openai_base(raw: Option<&str>) -> Result<String, String> {
    let raw = raw.map(str::trim).filter(|text| !text.is_empty()).unwrap_or(DEFAULT_BASE);
    if raw.chars().any(char::is_whitespace) {
        return Err("The local model server address cannot contain spaces.".into());
    }
    let mut url = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(format!("The local model server must be an http(s) address, not {raw}."));
    }
    url = url.replacen("://0.0.0.0", "://127.0.0.1", 1);
    while url.ends_with('/') {
        url.pop();
    }
    if !url.ends_with("/v1") {
        url.push_str("/v1");
    }
    Ok(url)
}

pub fn local_model(model: &str, base_setting: Option<&str>) -> Result<Option<LocalModel>, String> {
    let model = model.trim();
    if model.is_empty() {
        return Ok(None);
    }
    let (provider, model_id) = match model.split_once('/') {
        Some((provider, model_id)) if !provider.is_empty() && !model_id.is_empty() => (Some(provider), model_id),
        _ => (None, model),
    };
    let local = provider == Some(PROVIDER) || (provider.is_none() && base_setting.is_some());
    if !local {
        return Ok(None);
    }
    let base_url = openai_base(base_setting.or(Some(DEFAULT_BASE)))?;
    Ok(Some(LocalModel { model: format!("{PROVIDER}/{model_id}"), model_id: model_id.to_owned(), base_url }))
}

/// What the server stores on a lease is `<harness>/<native id>`, so `opencode/ollama/qwen4:35b` means the native id `ollama/qwen4:35b`.
/// A bare `opencode/<name>` is OpenCode's own hosted provider and stays as it is.
pub fn native_model(model: &str) -> &str {
    let model = model.trim();
    match model.strip_prefix("opencode/") {
        Some(rest) if rest.contains('/') => rest,
        _ => model,
    }
}

pub fn tags_url(base: &str) -> String {
    let origin = base.strip_suffix("/v1").unwrap_or(base).trim_end_matches('/');
    format!("{origin}/api/tags")
}

pub fn host_label(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let host = rest.split('/').next().unwrap_or(rest);
    host.rsplit_once('@').map(|(_, host)| host).unwrap_or(host).to_owned()
}

fn model_name(row: &Value) -> Option<&str> {
    let text = row.as_str().or_else(|| ["name", "model", "id"].iter().find_map(|key| row.get(*key).and_then(Value::as_str)))?;
    let text = text.trim().strip_prefix("ollama/").unwrap_or(text.trim());
    (!text.is_empty() && !text.contains(char::is_whitespace)).then_some(text)
}

pub fn parse_local_models(body: &Value) -> Vec<HarnessModel> {
    let rows = body.get("models").and_then(Value::as_array).or_else(|| body.get("data").and_then(Value::as_array));
    let Some(rows) = rows else { return Vec::new() };
    let models = rows.iter().filter_map(model_name).map(|name| from_id(&format!("{PROVIDER}/{name}"), Some(name))).collect();
    dedupe(models)
}

pub fn probe_bases() -> Vec<String> {
    let mut bases = Vec::new();
    if let Some(host) = raw_var("OLLAMA_HOST") {
        if let Ok(url) = openai_base(Some(&host)) {
            bases.push(url);
        }
    }
    if let Ok(url) = openai_base(None) {
        if !bases.iter().any(|have| have == &url) {
            bases.push(url);
        }
    }
    bases
}

pub async fn discover(probe: &dyn ModelProbe) -> Vec<HarnessModel> {
    let mut models = Vec::new();
    for base in probe_bases() {
        let result = probe.fetch_json(&tags_url(&base), &[]).await;
        if result.error.is_some() {
            continue;
        }
        models.extend(parse_local_models(&result.body));
    }
    dedupe(models)
}

fn has_model(body: &Value, wanted: &str) -> bool {
    let latest = format!("{wanted}:latest");
    let rows = body.get("models").and_then(Value::as_array).or_else(|| body.get("data").and_then(Value::as_array));
    rows.is_some_and(|rows| rows.iter().filter_map(model_name).any(|name| name == wanted || name == latest))
}

/// Fails with a plain message when the server is down or the model is not installed, instead of OpenCode's generic "Unexpected server error".
pub async fn preflight(probe: &dyn ModelProbe, local: &LocalModel) -> Result<(), String> {
    let host = host_label(&local.base_url);
    let result = probe.fetch_json(&tags_url(&local.base_url), &[]).await;
    if result.status == 0 {
        return Err(format!(
            "The local model server at {host} is not reachable. Start it (for Ollama: `ollama serve`) or set OLLAMA_HOST / the harness baseUrl setting to where it runs, then start the run again."
        ));
    }
    if result.error.is_some() {
        return Err(format!(
            "The local model server at {host} answered {} to the model list request, so it does not look like an Ollama server. Check the address.",
            result.error.unwrap_or_default()
        ));
    }
    if !has_model(&result.body, &local.model_id) {
        let installed: Vec<String> = parse_local_models(&result.body).into_iter().map(|model| model.label).collect();
        let have = if installed.is_empty() { "none".to_owned() } else { installed.join(", ") };
        return Err(format!(
            "The model {id} is not installed on the local model server at {host} (installed: {have}). Run `ollama pull {id}`, or choose an installed model.",
            id = local.model_id
        ));
    }
    Ok(())
}

pub fn merge_models(catalog: &mut HarnessModelCatalog, extra: Vec<HarnessModel>) {
    if extra.is_empty() {
        return;
    }
    let mut seen: Vec<String> = catalog.models.iter().map(|model| model.id.clone()).collect();
    for model in extra {
        if seen.iter().any(|id| id == &model.id) {
            continue;
        }
        seen.push(model.id.clone());
        catalog.models.push(model);
    }
    if catalog.models.is_empty() {
        return;
    }
    catalog.status = HarnessModelStatus::Ok;
    catalog.detail = None;
    catalog.stale = false;
    if catalog.checked_at.is_none() {
        catalog.checked_at = Some(autopilot_contracts::js::now_iso());
    }
}

fn model_entry(model_id: &str, current: bool) -> Value {
    let limit = json!({ "context": CONTEXT_TOKENS, "output": OUTPUT_TOKENS });
    if current {
        json!({ "name": model_id, "limit": limit, "capabilities": { "tools": true } })
    } else {
        json!({ "name": model_id, "tool_call": true, "limit": limit })
    }
}

fn upsert_model(provider: &mut Value, model_id: &str, current: bool) {
    let Some(object) = provider.as_object_mut() else { return };
    let models = object.entry("models").or_insert_with(|| Value::Object(Map::new()));
    if let Some(models) = models.as_object_mut() {
        models.insert(model_id.to_owned(), model_entry(model_id, current));
    }
}

fn object_mut(root: &mut Value) -> &mut Map<String, Value> {
    if !root.is_object() {
        *root = Value::Object(Map::new());
    }
    root.as_object_mut().expect("just set")
}

pub fn merge_provider(mut existing: Value, base_url: &str, model_id: &str) -> Result<Value, String> {
    if !existing.is_null() && !existing.is_object() {
        return Err("OpenCode's config is not a JSON object, so the local model server was not added to it.".into());
    }
    if existing.is_null() {
        existing = Value::Object(Map::new());
    }
    {
        let root = object_mut(&mut existing);
        let provider = root.entry("provider").or_insert_with(|| Value::Object(Map::new()));
        if !provider.is_object() {
            *provider = Value::Object(Map::new());
        }
        let entry = provider.as_object_mut().expect("just set").entry(PROVIDER).or_insert_with(|| {
            json!({
                "npm": "@ai-sdk/openai-compatible",
                "name": "Ollama",
                "options": {}
            })
        });
        if !entry.is_object() {
            *entry = json!({ "npm": "@ai-sdk/openai-compatible", "name": "Ollama", "options": {} });
        }
        if let Some(object) = entry.as_object_mut() {
            object.entry("npm").or_insert_with(|| json!("@ai-sdk/openai-compatible"));
            object.entry("name").or_insert_with(|| json!("Ollama"));
            let options = object.entry("options").or_insert_with(|| Value::Object(Map::new()));
            if !options.is_object() {
                *options = Value::Object(Map::new());
            }
            if let Some(options) = options.as_object_mut() {
                options.insert("baseURL".into(), json!(base_url));
                options.entry("apiKey").or_insert_with(|| json!("ollama"));
            }
        }
        upsert_model(entry, model_id, false);
    }
    {
        let root = object_mut(&mut existing);
        let providers = root.entry("providers").or_insert_with(|| Value::Object(Map::new()));
        if !providers.is_object() {
            *providers = Value::Object(Map::new());
        }
        let entry = providers.as_object_mut().expect("just set").entry(PROVIDER).or_insert_with(|| json!({ "name": "Ollama", "settings": {} }));
        if !entry.is_object() {
            *entry = json!({ "name": "Ollama", "settings": {} });
        }
        if let Some(object) = entry.as_object_mut() {
            object.entry("name").or_insert_with(|| json!("Ollama"));
            let settings = object.entry("settings").or_insert_with(|| Value::Object(Map::new()));
            if !settings.is_object() {
                *settings = Value::Object(Map::new());
            }
            if let Some(settings) = settings.as_object_mut() {
                settings.insert("baseURL".into(), json!(base_url));
                settings.entry("apiKey").or_insert_with(|| json!("ollama"));
            }
        }
        upsert_model(entry, model_id, true);
    }
    if existing.get("$schema").is_none() {
        object_mut(&mut existing).insert("$schema".into(), json!("https://opencode.ai/config.json"));
    }
    Ok(existing)
}

pub async fn write_provider(config_home: &Path, base_url: &str, model_id: &str) -> anyhow::Result<()> {
    let dir = config_home.join("opencode");
    tokio::fs::create_dir_all(&dir).await?;
    let path = dir.join("opencode.json");
    let existing = match tokio::fs::read_to_string(&path).await {
        Ok(text) if text.trim().is_empty() => Value::Null,
        Ok(text) => serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("{} is not JSON, so the local model server was not added to it.", path.display()))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(err) => return Err(err.into()),
    };
    let next = merge_provider(existing, base_url, model_id).map_err(anyhow::Error::msg)?;
    let mut bytes = serde_json::to_vec_pretty(&next)?;
    bytes.push(b'\n');
    tokio::fs::write(&path, bytes).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_worker_kit::http::FetchJsonResult;
    use serde_json::json;

    #[test]
    fn a_local_address_gains_a_scheme_and_the_openai_suffix() {
        assert_eq!(openai_base(None).unwrap(), "http://127.0.0.1:11434/v1");
        assert_eq!(openai_base(Some("http://mac.local:11434")).unwrap(), "http://mac.local:11434/v1");
        assert_eq!(openai_base(Some("http://127.0.0.1:11434/v1/")).unwrap(), "http://127.0.0.1:11434/v1");
        assert_eq!(openai_base(Some("0.0.0.0:11434")).unwrap(), "http://127.0.0.1:11434/v1");
        assert_eq!(tags_url("http://127.0.0.1:11434/v1"), "http://127.0.0.1:11434/api/tags");
        assert_eq!(host_label("http://user:secret@mac.local:11434/v1"), "mac.local:11434");
        assert!(openai_base(Some("file:///tmp/models")).is_err());
        assert!(openai_base(Some("http://mac.local/my server")).is_err());
    }

    #[test]
    fn only_an_ollama_model_or_a_bare_name_with_a_server_is_local() {
        let local = local_model("ollama/qwen4:35b-a3b-nvfp4", None).unwrap().unwrap();
        assert_eq!(local.model, "ollama/qwen4:35b-a3b-nvfp4");
        assert_eq!(local.model_id, "qwen4:35b-a3b-nvfp4");
        assert_eq!(local.base_url, DEFAULT_BASE);
        assert!(local_model("provider/model", None).unwrap().is_none());
        assert!(local_model("qwen4:35b", None).unwrap().is_none());
        let named = local_model("qwen4:35b", Some("http://mac.local:11434")).unwrap().unwrap();
        assert_eq!(named.model, "ollama/qwen4:35b");
        assert_eq!(named.base_url, "http://mac.local:11434/v1");
        assert!(local_model("provider/model", Some("http://mac.local:11434")).unwrap().is_none());
    }

    struct Fixed(FetchJsonResult);

    #[async_trait::async_trait]
    impl ModelProbe for Fixed {
        async fn run(&self, _: &str, _: &[String], _: &autopilot_worker_kit::env::Env) -> autopilot_worker_kit::models::CommandResult {
            unreachable!()
        }
        async fn fetch_json(&self, _: &str, _: &[(String, String)]) -> FetchJsonResult {
            FetchJsonResult { status: self.0.status, body: self.0.body.clone(), retry_after: None, error: self.0.error.clone() }
        }
        async fn read_json(&self, _: &Path) -> Option<Value> {
            None
        }
    }

    fn reply(status: u16, body: Value, error: Option<&str>) -> Fixed {
        Fixed(FetchJsonResult { status, body, retry_after: None, error: error.map(str::to_owned) })
    }

    #[test]
    fn a_stored_lease_model_loses_only_the_harness_prefix() {
        assert_eq!(native_model("opencode/ollama/qwen4:35b-a3b-nvfp4"), "ollama/qwen4:35b-a3b-nvfp4");
        assert_eq!(native_model("opencode/big-pickle"), "opencode/big-pickle");
        assert_eq!(native_model("ollama/qwen4:35b"), "ollama/qwen4:35b");
        assert_eq!(native_model("anthropic/claude-sonnet-4"), "anthropic/claude-sonnet-4");
    }

    #[tokio::test]
    async fn a_down_server_or_missing_model_fails_with_a_plain_message() {
        let local = local_model("ollama/qwen4:35b-a3b-nvfp4", None).unwrap().unwrap();
        let down = preflight(&reply(0, Value::Null, Some("network request failed")), &local).await.unwrap_err();
        assert!(down.contains("127.0.0.1:11434 is not reachable") && down.contains("ollama serve"), "{down}");
        let wrong = preflight(&reply(404, Value::Null, Some("HTTP 404")), &local).await.unwrap_err();
        assert!(wrong.contains("HTTP 404"), "{wrong}");
        let missing = preflight(&reply(200, json!({ "models": [{ "name": "other:7b" }] }), None), &local).await.unwrap_err();
        assert!(missing.contains("ollama pull qwen4:35b-a3b-nvfp4") && missing.contains("other:7b"), "{missing}");
        preflight(&reply(200, json!({ "models": [{ "name": "qwen4:35b-a3b-nvfp4" }] }), None), &local).await.unwrap();
        let bare = local_model("ollama/qwen4", None).unwrap().unwrap();
        preflight(&reply(200, json!({ "models": [{ "name": "qwen4:latest" }] }), None), &bare).await.unwrap();
    }

    #[test]
    fn tag_lists_become_ollama_model_ids() {
        let models = parse_local_models(&json!({
            "models": [
                { "name": "qwen4:35b-a3b-nvfp4" },
                { "name": "qwen4:35b-a3b-nvfp4" },
                { "model": "ollama/other:7b" },
                { "name": "" }
            ]
        }));
        assert_eq!(
            models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
            ["ollama/qwen4:35b-a3b-nvfp4", "ollama/other:7b"]
        );
        let openai = parse_local_models(&json!({ "data": [{ "id": "qwen4:35b-a3b-nvfp4" }] }));
        assert_eq!(openai[0].id, "ollama/qwen4:35b-a3b-nvfp4");
        assert_eq!(openai[0].label, "qwen4:35b-a3b-nvfp4");
    }

    #[test]
    fn a_provider_is_added_beside_an_existing_one() {
        let existing = json!({
            "provider": { "other": { "name": "Other" }, "ollama": { "models": { "kept:7b": { "name": "kept" } } } },
            "model": "other/x"
        });
        let next = merge_provider(existing, "http://127.0.0.1:11434/v1", "qwen4:35b").unwrap();
        assert_eq!(next["provider"]["other"]["name"], "Other");
        assert_eq!(next["model"], "other/x");
        assert_eq!(next["provider"]["ollama"]["options"]["baseURL"], "http://127.0.0.1:11434/v1");
        assert_eq!(next["provider"]["ollama"]["options"]["apiKey"], "ollama");
        assert_eq!(next["provider"]["ollama"]["models"]["qwen4:35b"]["limit"]["context"], 65536);
        assert_eq!(next["provider"]["ollama"]["models"]["qwen4:35b"]["tool_call"], true);
        assert!(next["provider"]["ollama"]["models"]["qwen4:35b"].get("capabilities").is_none());
        assert_eq!(next["provider"]["ollama"]["models"]["kept:7b"]["name"], "kept");
        assert_eq!(next["providers"]["ollama"]["settings"]["baseURL"], "http://127.0.0.1:11434/v1");
        assert_eq!(next["providers"]["ollama"]["models"]["qwen4:35b"]["capabilities"]["tools"], true);
        assert!(next["providers"]["ollama"].get("package").is_none());
        assert_eq!(next["$schema"], "https://opencode.ai/config.json");
        assert!(merge_provider(json!(["nope"]), "http://127.0.0.1:11434/v1", "qwen").is_err());
    }

    #[test]
    fn a_local_list_repairs_a_failed_command_listing() {
        let mut catalog = HarnessModelCatalog {
            status: HarnessModelStatus::Error,
            models: Vec::new(),
            stale: false,
            checked_at: None,
            detail: Some("failed".into()),
        };
        merge_models(&mut catalog, parse_local_models(&json!({ "models": [{ "name": "qwen4:35b" }] })));
        assert_eq!(catalog.status, HarnessModelStatus::Ok);
        assert!(catalog.detail.is_none());
        assert_eq!(catalog.models[0].id, "ollama/qwen4:35b");
        assert!(catalog.checked_at.is_some());
    }

    #[tokio::test]
    async fn the_provider_is_written_into_the_run_config() {
        let home = std::env::temp_dir().join(format!("autopilot-opencode-local-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&home).await;
        write_provider(&home, "http://127.0.0.1:11434/v1", "qwen4:35b").await.unwrap();
        let text = tokio::fs::read_to_string(home.join("opencode").join("opencode.json")).await.unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["provider"]["ollama"]["options"]["baseURL"], "http://127.0.0.1:11434/v1");
        write_provider(&home, "http://mac.local:11434/v1", "qwen4:35b").await.unwrap();
        let text = tokio::fs::read_to_string(home.join("opencode").join("opencode.json")).await.unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["provider"]["ollama"]["options"]["baseURL"], "http://mac.local:11434/v1");
        let _ = tokio::fs::remove_dir_all(&home).await;
    }
}
