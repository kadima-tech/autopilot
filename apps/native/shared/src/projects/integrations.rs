//! The project page's tracker connections (`LinearIntegrationPanel.tsx`,
//! `GithubIntegrationPanel.tsx`): the form drafts, their
//! `project.integration.*` payloads, the delivery line
//! (`projectTaskDelivery`) and the web's result sentences.

use crate::api::ProjectIntegration;
use crate::present::plural;
use serde_json::{json, Map, Value};

pub const LINEAR: &str = "linear";
pub const GITHUB: &str = "github";

fn provider_label(provider: &str) -> Option<&'static str> {
    match provider {
        LINEAR => Some("Linear"),
        GITHUB => Some("GitHub Issues"),
        _ => None,
    }
}

/// `integration.auth?.state ?? (configured ? "connected" : "disconnected")`.
pub fn auth_state(integration: &ProjectIntegration) -> &str {
    match integration.auth.state.as_str() {
        "" if integration.configured => "connected",
        "" => "disconnected",
        state => state,
    }
}

fn tracker_usable(integration: &ProjectIntegration) -> bool {
    integration.enabled
        && integration.configured
        && auth_state(integration) == "connected"
        && integration.status.state != "error"
}

fn unavailable_reason(provider: &str, integration: Option<&ProjectIntegration>) -> String {
    let label = provider_label(provider).unwrap_or(provider);
    let Some(integration) = integration else {
        return format!("No {label} connection is configured for this project; the Autopilot board is the source of truth.");
    };
    if !integration.enabled {
        return format!(
            "The {label} connection is disabled; the Autopilot board is the source of truth."
        );
    }
    if auth_state(integration) == "needs_reauth" {
        let detail = integration
            .auth
            .message
            .as_ref()
            .map(|m| format!(" {m}"))
            .unwrap_or_default();
        return format!("{label} needs reauthorization before it can sync tickets.{detail} The Autopilot board is the source of truth until then.");
    }
    if !integration.configured {
        return format!(
            "The {label} connection is not configured; the Autopilot board is the source of truth."
        );
    }
    let detail = integration
        .status
        .message
        .as_ref()
        .map(|m| format!(": {m}"))
        .unwrap_or_default();
    format!(
        "The {label} connection is not usable{detail}; the Autopilot board is the source of truth."
    )
}

/// Which delivery state wins (`ProjectTaskDelivery`), reduced to what the
/// panels show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub label: &'static str,
    pub reason: Option<String>,
}

impl Delivery {
    /// `Delivery source of truth: <label> — <reason>`.
    pub fn line(&self) -> String {
        match &self.reason {
            Some(reason) => format!("Delivery source of truth: {} — {reason}", self.label),
            None => format!("Delivery source of truth: {}", self.label),
        }
    }
}

/// `projectTaskDelivery({ externalSource }, integrations)`.
pub fn task_delivery(external: Option<&str>, integrations: &[ProjectIntegration]) -> Delivery {
    let platform = |reason: String| Delivery {
        label: "Platform",
        reason: Some(reason),
    };
    if let Some(source) = external {
        let Some(label) = provider_label(source) else {
            return platform(format!(
                "\"{source}\" is not a supported tracker; the Autopilot board is the source of truth."
            ));
        };
        let integration = integrations.iter().find(|i| i.provider == source);
        return match integration {
            Some(integration) if tracker_usable(integration) => Delivery {
                label,
                reason: None,
            },
            _ => platform(unavailable_reason(source, integration)),
        };
    }
    let usable: Vec<_> = integrations.iter().filter(|i| tracker_usable(i)).collect();
    if let [only] = usable.as_slice() {
        let label = provider_label(&only.provider).unwrap_or("the tracker");
        return platform(format!("No ticket is linked yet; the Autopilot board is the source of truth until {label} adopts this card."));
    }
    if usable.len() > 1 {
        return platform("More than one tracker is configured and this card has no ticket; the Autopilot board is the source of truth.".to_owned());
    }
    if let Some(broken) = integrations.iter().find(|i| i.auth.state == "needs_reauth") {
        return platform(unavailable_reason(&broken.provider, Some(broken)));
    }
    platform(if integrations.is_empty() {
        "No issue tracker is configured; the Autopilot board is the source of truth.".to_owned()
    } else {
        "The configured tracker connection is not usable; the Autopilot board is the source of truth."
            .to_owned()
    })
}

fn config_string(integration: Option<&ProjectIntegration>, key: &str) -> String {
    integration
        .and_then(|i| i.config.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn config_on(integration: Option<&ProjectIntegration>, key: &str) -> bool {
    integration.is_none_or(|i| i.config_on(key))
}

/// The three sync toggles both panels share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncToggles {
    pub import_issues: bool,
    pub export_tasks: bool,
    pub auto_start: bool,
}

impl SyncToggles {
    pub fn read(integration: Option<&ProjectIntegration>) -> Self {
        Self {
            import_issues: config_on(integration, "importIssues"),
            export_tasks: config_on(integration, "exportTasks"),
            auto_start: config_on(integration, "autoStart"),
        }
    }

    fn write(&self, config: &mut Map<String, Value>) {
        config.insert("importIssues".into(), json!(self.import_issues));
        config.insert("exportTasks".into(), json!(self.export_tasks));
        config.insert("autoStart".into(), json!(self.auto_start));
    }
}

fn save_payload(
    project_id: &str,
    existing: Option<&ProjectIntegration>,
    provider: &str,
    name: &str,
    config: Value,
) -> Value {
    let mut payload = Map::new();
    payload.insert("projectId".into(), json!(project_id));
    if let Some(existing) = existing {
        payload.insert("integrationId".into(), json!(existing.id));
    }
    payload.insert("provider".into(), json!(provider));
    payload.insert("name".into(), json!(name));
    payload.insert("enabled".into(), json!(true));
    payload.insert("config".into(), config);
    Value::Object(payload)
}

/// `project.integration.sync`.
pub fn sync_payload(project_id: &str, existing: Option<&ProjectIntegration>) -> Value {
    match existing {
        Some(existing) => json!({ "projectId": project_id, "integrationId": existing.id }),
        None => json!({ "projectId": project_id }),
    }
}

/// `project.integration.delete`.
pub fn delete_payload(project_id: &str, existing: &ProjectIntegration) -> Value {
    json!({ "projectId": project_id, "integrationId": existing.id })
}

/// The note after `project.integration.sync`: the first per-issue error, or
/// `complete`.
pub fn sync_note(result: Option<&Value>, complete: &str) -> String {
    let errors = result
        .and_then(|r| r.get("errors"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    match errors.first() {
        None => complete.to_owned(),
        Some(first) => {
            let first = match first {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let n = errors.len();
            format!("Synced with {n} issue error{}: {first}", plural(n))
        }
    }
}

/// `Last synced … · N imported, N pushed`, once a sync has run.
pub fn last_synced(integration: &ProjectIntegration) -> Option<String> {
    let at = integration.last_synced_at.as_deref()?;
    let stats = integration.status.stats.as_ref().map(|stats| {
        let count = |key: &str| stats.get(key).and_then(Value::as_f64).unwrap_or(0.);
        format!(
            " · {} imported, {} pushed",
            count("imported"),
            count("pushedToRemote")
        )
    });
    Some(format!("Last synced {at}{}", stats.unwrap_or_default()))
}

/// The confirmation the web asks before `project.integration.delete`.
pub fn remove_question(provider: &str) -> &'static str {
    match provider {
        LINEAR => "Remove this project's Linear connection? Existing tickets stay on the board.",
        _ => "Remove this project's GitHub Issues connection? Existing issues stay on the board.",
    }
}

/* -------------------------------------------------------------------- */
/* Linear                                                                */
/* -------------------------------------------------------------------- */

/// The Linear form as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearDraft {
    pub team_id: String,
    pub assignee_id: String,
    pub api_key: String,
    pub toggles: SyncToggles,
}

impl LinearDraft {
    /// The form for a connection; the API key always starts blank.
    pub fn read(integration: Option<&ProjectIntegration>) -> Self {
        Self {
            team_id: config_string(integration, "teamId"),
            assignee_id: config_string(integration, "assigneeId"),
            api_key: String::new(),
            toggles: SyncToggles::read(integration),
        }
    }

    /// `project.integration.save` for Linear. A blank key keeps the saved one.
    pub fn save_payload(
        &self,
        project_id: &str,
        existing: Option<&ProjectIntegration>,
    ) -> Result<Value, String> {
        let team = self.team_id.trim();
        if team.is_empty() {
            return Err("Enter the Linear team UUID this project should sync with.".to_owned());
        }
        let mut config = Map::new();
        let key = self.api_key.trim();
        if !key.is_empty() {
            config.insert("apiKey".into(), json!(key));
        }
        config.insert("teamId".into(), json!(team));
        let assignee = self.assignee_id.trim();
        config.insert(
            "assigneeId".into(),
            if assignee.is_empty() {
                Value::Null
            } else {
                json!(assignee)
            },
        );
        self.toggles.write(&mut config);
        Ok(save_payload(
            project_id,
            existing,
            LINEAR,
            "Linear",
            Value::Object(config),
        ))
    }
}

/// The note after saving a Linear connection.
pub fn linear_saved(existing: bool) -> &'static str {
    if existing {
        "Linear connection updated."
    } else {
        "Linear connection saved."
    }
}

/// The API key field's placeholder.
pub fn linear_key_placeholder(integration: Option<&ProjectIntegration>) -> &'static str {
    let saved = integration.is_some_and(|i| {
        i.configured
            || i.config
                .get("hasApiKey")
                .is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false)))
    });
    if saved {
        "Saved — leave blank to keep the existing key"
    } else {
        "lin_api_… (or set LINEAR_API_KEY)"
    }
}

/* -------------------------------------------------------------------- */
/* GitHub Issues                                                         */
/* -------------------------------------------------------------------- */

/// The GitHub Issues form as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubDraft {
    pub repository: String,
    pub assignee_login: String,
    /// Comma-separated, as the field shows it.
    pub exclude_labels: String,
    pub toggles: SyncToggles,
}

impl GithubDraft {
    pub fn read(integration: Option<&ProjectIntegration>) -> Self {
        let labels = integration
            .and_then(|i| i.config.get("excludeLabels"))
            .and_then(Value::as_array)
            .map(|labels| {
                labels
                    .iter()
                    .map(|l| match l {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        Self {
            repository: config_string(integration, "repository"),
            assignee_login: config_string(integration, "assigneeLogin"),
            exclude_labels: labels,
            toggles: SyncToggles::read(integration),
        }
    }

    /// `connectionConfig(repositoryOverride)`.
    pub fn config(&self, repository: Option<&str>) -> Value {
        let mut config = Map::new();
        let repository = repository.unwrap_or(&self.repository).trim();
        if !repository.is_empty() {
            config.insert("repository".into(), json!(repository));
        }
        let assignee = self.assignee_login.trim();
        config.insert(
            "assigneeLogin".into(),
            if assignee.is_empty() {
                Value::Null
            } else {
                json!(assignee)
            },
        );
        let labels: Vec<&str> = self
            .exclude_labels
            .split(',')
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        config.insert("excludeLabels".into(), json!(labels));
        self.toggles.write(&mut config);
        Value::Object(config)
    }

    /// `validRepository`: an `owner/name` must be linked before saving.
    pub fn check_repository(&self, has_token: bool) -> Result<(), &'static str> {
        let repo = self.repository.trim();
        let valid = repo
            .split_once('/')
            .is_some_and(|(owner, name)| valid_part(owner) && valid_part(name));
        if valid {
            Ok(())
        } else if has_token {
            Err("Choose a repository from the picker before saving this connection.")
        } else {
            Err("Connect GitHub, then choose a repository for this project.")
        }
    }

    /// `project.integration.save` for GitHub Issues, optionally linking
    /// `repository` instead of the draft's.
    pub fn save_payload(
        &self,
        project_id: &str,
        existing: Option<&ProjectIntegration>,
        repository: Option<&str>,
    ) -> Value {
        save_payload(
            project_id,
            existing,
            GITHUB,
            "GitHub Issues",
            self.config(repository),
        )
    }
}

fn valid_part(part: &str) -> bool {
    !part.is_empty() && !part.contains('/') && !part.chars().any(char::is_whitespace)
}

/// The note after saving a GitHub Issues connection.
pub fn github_saved(existing: bool) -> &'static str {
    if existing {
        "GitHub Issues connection updated."
    } else {
        "GitHub Issues connection saved."
    }
}

/// What the GitHub panel knows about the connection's credential.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GithubAccount {
    pub has_token: bool,
    pub token_source: Option<String>,
    pub oauth_login: Option<String>,
    pub scopes: Vec<String>,
    /// Scopes Autopilot requests that this connection was not granted: it
    /// was authorized before they were requested. Reconnecting adds them.
    pub missing_scopes: Vec<String>,
    pub needs_reauth: bool,
    pub auth_message: Option<String>,
    /// The credential is the install's GitHub account, shared by every
    /// project, rather than one saved on this connection.
    pub shared: bool,
}

pub const REAUTH_FALLBACK: &str =
    "The saved credential was rejected. Reconnect to resume issue sync and delivery.";

pub const OAUTH_UNAVAILABLE_HINT: &str =
    "Set GITHUB_OAUTH_CLIENT_ID in the checkout's .env and enable Device Flow on that OAuth App.";

impl GithubAccount {
    pub fn read(integration: Option<&ProjectIntegration>) -> Self {
        let Some(integration) = integration else {
            return Self::default();
        };
        let config = &integration.config;
        let text = |key: &str| config.get(key).and_then(Value::as_str).map(str::to_owned);
        let has_token = config.get("hasToken") == Some(&Value::Bool(true));
        let state = match integration.auth.state.as_str() {
            "" if has_token => "connected",
            "" => "disconnected",
            state => state,
        };
        Self {
            has_token,
            token_source: text("tokenSource"),
            oauth_login: text("oauthLogin"),
            scopes: string_list(config.get("oauthScopes")),
            missing_scopes: string_list(config.get("oauthMissingScopes")),
            needs_reauth: state == "needs_reauth",
            auth_message: integration.auth.message.clone(),
            shared: config.get("sharedCredential") == Some(&Value::Bool(true)),
        }
    }

    /// The install's already-authorized account from
    /// `GET /api/integrations/github/oauth/status`, for a project that has no
    /// connection of its own yet: it can pick a repository straight away.
    pub fn shared(status: &Value) -> Option<Self> {
        let account = status.get("account")?.as_object()?;
        Some(Self {
            has_token: true,
            token_source: Some("oauth".to_owned()),
            oauth_login: account
                .get("login")
                .and_then(Value::as_str)
                .map(str::to_owned),
            scopes: string_list(account.get("scopes")),
            missing_scopes: string_list(account.get("missingScopes")),
            shared: true,
            ..Self::default()
        })
    }

    /// The account line under "GitHub account".
    pub fn summary(&self) -> String {
        match (&self.token_source, &self.oauth_login) {
            (Some(source), Some(login)) if source == "oauth" => {
                let mut line = format!("Connected as @{login}");
                if !self.scopes.is_empty() {
                    line.push_str(&format!(" · scopes: {}", self.scopes.join(", ")));
                }
                if self.shared {
                    line.push_str(" · shared by every project");
                }
                line
            }
            _ if self.has_token => "This connection uses a saved access token. Reconnect with GitHub to replace it with an OAuth token.".to_owned(),
            _ => "Authorize Autopilot in the browser. No personal access token needs to be copied here.".to_owned(),
        }
    }

    pub fn reauth_message(&self) -> String {
        self.auth_message
            .clone()
            .unwrap_or_else(|| REAUTH_FALLBACK.to_owned())
    }

    /// The warning for a connection missing requested scopes, naming what
    /// each one is for so the user knows why to reconnect.
    pub fn missing_scopes_message(&self) -> Option<String> {
        if self.missing_scopes.is_empty() {
            return None;
        }
        let names = self
            .missing_scopes
            .iter()
            .map(|scope| match scope_purpose(scope) {
                Some(purpose) => format!("{scope} ({purpose})"),
                None => scope.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "This GitHub connection was authorized without {names}. Reconnect with GitHub to grant it."
        ))
    }

    /// The reconnect button's label.
    pub fn reconnect_label(&self) -> &'static str {
        if self.needs_reauth {
            "Reconnect GitHub"
        } else if self.has_token {
            "Reconnect with GitHub"
        } else {
            "Connect with GitHub"
        }
    }

    /// The repository line when none is linked.
    pub fn repository_placeholder(&self) -> &'static str {
        if self.has_token {
            "No repository linked yet"
        } else {
            "Connect GitHub to choose one"
        }
    }

    pub fn repository_hint(&self) -> &'static str {
        if self.has_token {
            "Search the repositories your GitHub account can access; no owner/name needs to be typed."
        } else {
            "Authorize Autopilot first; the repository picker appears after the connection completes."
        }
    }
}

/// What runs use a scope Autopilot requests for.
fn scope_purpose(scope: &str) -> Option<&'static str> {
    match scope {
        "repo" => Some("runs fetch and push repositories"),
        "workflow" => Some("runs change .github/workflows"),
        "read:packages" => Some("runs install private GitHub Packages"),
        _ => None,
    }
}

/// A JSON array as strings; non-string entries keep their JSON text.
fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `oauthAvailable` as an unconnected project's row carries it, if it does.
pub fn oauth_available_flag(integration: Option<&ProjectIntegration>) -> Option<bool> {
    integration
        .and_then(|i| i.config.get("oauthAvailable"))
        .map(|v| v != &Value::Bool(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{IntegrationAuth, IntegrationStatus};

    fn integration(provider: &str, config: Value) -> ProjectIntegration {
        ProjectIntegration {
            id: format!("int-{provider}"),
            provider: provider.into(),
            enabled: true,
            configured: true,
            config: config.as_object().cloned().unwrap_or_default(),
            auth: IntegrationAuth {
                state: "connected".into(),
                message: None,
            },
            status: IntegrationStatus {
                state: "ok".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn linear_save_requires_a_team_and_keeps_a_blank_key_out() {
        let mut draft = LinearDraft::read(None);
        assert!(draft.toggles.import_issues && draft.toggles.export_tasks);
        assert_eq!(
            draft.save_payload("p1", None),
            Err("Enter the Linear team UUID this project should sync with.".to_owned())
        );
        draft.team_id = "  team-1 ".into();
        draft.toggles.auto_start = false;
        assert_eq!(
            draft.save_payload("p1", None).unwrap(),
            json!({
                "projectId": "p1",
                "provider": "linear",
                "name": "Linear",
                "enabled": true,
                "config": {
                    "teamId": "team-1",
                    "assigneeId": null,
                    "importIssues": true,
                    "exportTasks": true,
                    "autoStart": false,
                },
            })
        );
    }

    #[test]
    fn linear_save_updates_the_existing_connection_with_a_new_key() {
        let existing = integration(
            "linear",
            json!({ "teamId": "t", "assigneeId": "u1", "importIssues": false, "hasApiKey": true }),
        );
        let mut draft = LinearDraft::read(Some(&existing));
        assert_eq!(draft.team_id, "t");
        assert_eq!(draft.assignee_id, "u1");
        assert!(!draft.toggles.import_issues);
        draft.api_key = " lin_api_x ".into();
        let payload = draft.save_payload("p1", Some(&existing)).unwrap();
        assert_eq!(payload["integrationId"], "int-linear");
        assert_eq!(payload["config"]["apiKey"], "lin_api_x");
        assert_eq!(payload["config"]["assigneeId"], "u1");
        assert_eq!(
            linear_key_placeholder(Some(&existing)),
            "Saved — leave blank to keep the existing key"
        );
        assert_eq!(
            linear_key_placeholder(None),
            "lin_api_… (or set LINEAR_API_KEY)"
        );
    }

    #[test]
    fn github_config_splits_labels_and_overrides_the_repository() {
        let existing = integration(
            "github",
            json!({ "repository": "acme/app", "excludeLabels": ["wontfix", "duplicate"], "hasToken": true }),
        );
        let mut draft = GithubDraft::read(Some(&existing));
        assert_eq!(draft.exclude_labels, "wontfix, duplicate");
        draft.exclude_labels = " a, ,b ,".into();
        let payload = draft.save_payload("p1", Some(&existing), Some("acme/other"));
        assert_eq!(
            payload["config"],
            json!({
                "repository": "acme/other",
                "assigneeLogin": null,
                "excludeLabels": ["a", "b"],
                "importIssues": true,
                "exportTasks": true,
                "autoStart": true,
            })
        );
        assert_eq!(payload["name"], "GitHub Issues");
        draft.repository = String::new();
        assert!(draft.config(None).get("repository").is_none());
    }

    #[test]
    fn github_repository_must_be_owner_slash_name() {
        let mut draft = GithubDraft::read(None);
        assert_eq!(
            draft.check_repository(false),
            Err("Connect GitHub, then choose a repository for this project.")
        );
        for bad in ["acme", "acme/", "/app", "a/b/c", "ac me/app"] {
            draft.repository = bad.into();
            assert_eq!(
                draft.check_repository(true),
                Err("Choose a repository from the picker before saving this connection."),
                "{bad}"
            );
        }
        draft.repository = " acme/app ".into();
        assert_eq!(draft.check_repository(true), Ok(()));
    }

    #[test]
    fn sync_notes_count_issue_errors() {
        assert_eq!(
            sync_note(None, "Linear sync complete."),
            "Linear sync complete."
        );
        assert_eq!(
            sync_note(Some(&json!({ "errors": ["boom"] })), "x"),
            "Synced with 1 issue error: boom"
        );
        assert_eq!(
            sync_note(Some(&json!({ "errors": ["a", "b"] })), "x"),
            "Synced with 2 issue errors: a"
        );
    }

    #[test]
    fn last_synced_shows_stats_when_present() {
        let mut linear = integration("linear", json!({}));
        assert_eq!(last_synced(&linear), None);
        linear.last_synced_at = Some("2026-01-01T00:00:00Z".into());
        assert_eq!(
            last_synced(&linear).unwrap(),
            "Last synced 2026-01-01T00:00:00Z"
        );
        linear.status.stats = json!({ "imported": 3 }).as_object().cloned();
        assert_eq!(
            last_synced(&linear).unwrap(),
            "Last synced 2026-01-01T00:00:00Z · 3 imported, 0 pushed"
        );
    }

    #[test]
    fn delivery_follows_project_task_delivery() {
        assert_eq!(
            task_delivery(Some("linear"), &[]).line(),
            "Delivery source of truth: Platform — No Linear connection is configured for this project; the Autopilot board is the source of truth."
        );
        let linear = integration("linear", json!({}));
        assert_eq!(
            task_delivery(Some("linear"), std::slice::from_ref(&linear)),
            Delivery {
                label: "Linear",
                reason: None
            }
        );
        let mut github = integration("github", json!({}));
        github.auth.state = "needs_reauth".into();
        github.auth.message = Some("Token revoked.".into());
        assert_eq!(
            task_delivery(Some("github"), &[github]).reason.unwrap(),
            "GitHub Issues needs reauthorization before it can sync tickets. Token revoked. The Autopilot board is the source of truth until then."
        );
        let mut broken = integration("linear", json!({}));
        broken.status.state = "error".into();
        broken.status.message = Some("bad key".into());
        assert_eq!(
            task_delivery(Some("linear"), &[broken]).reason.unwrap(),
            "The Linear connection is not usable: bad key; the Autopilot board is the source of truth."
        );
    }

    #[test]
    fn github_account_lines() {
        let mut github = integration(
            "github",
            json!({ "hasToken": true, "tokenSource": "oauth", "oauthLogin": "octo", "oauthScopes": ["repo"] }),
        );
        let account = GithubAccount::read(Some(&github));
        assert_eq!(account.summary(), "Connected as @octo · scopes: repo");
        assert_eq!(account.reconnect_label(), "Reconnect with GitHub");
        assert_eq!(account.missing_scopes_message(), None);
        github
            .config
            .insert("oauthMissingScopes".into(), json!(["read:packages"]));
        assert_eq!(
            GithubAccount::read(Some(&github)).missing_scopes_message().as_deref(),
            Some("This GitHub connection was authorized without read:packages (runs install private GitHub Packages). Reconnect with GitHub to grant it.")
        );
        github.auth.state = "needs_reauth".into();
        let account = GithubAccount::read(Some(&github));
        assert!(account.needs_reauth);
        assert_eq!(account.reauth_message(), REAUTH_FALLBACK);
        assert_eq!(account.reconnect_label(), "Reconnect GitHub");
        let none = GithubAccount::read(None);
        assert_eq!(none.reconnect_label(), "Connect with GitHub");
        assert_eq!(
            none.repository_placeholder(),
            "Connect GitHub to choose one"
        );
        assert!(none.summary().starts_with("Authorize Autopilot"));
    }

    #[test]
    fn shared_github_account() {
        let github = integration(
            "github",
            json!({ "hasToken": true, "tokenSource": "oauth", "oauthLogin": "octo", "sharedCredential": true }),
        );
        let account = GithubAccount::read(Some(&github));
        assert!(account.shared);
        assert_eq!(
            account.summary(),
            "Connected as @octo · shared by every project"
        );

        let status = json!({ "available": true, "account": { "login": "octo", "scopes": ["repo"], "missingScopes": ["workflow"] } });
        let shared = GithubAccount::shared(&status).expect("an authorized account");
        assert!(shared.has_token && shared.shared && !shared.needs_reauth);
        assert_eq!(shared.missing_scopes, vec!["workflow".to_owned()]);
        assert_eq!(shared.reconnect_label(), "Reconnect with GitHub");
        assert_eq!(shared.repository_placeholder(), "No repository linked yet");
        assert_eq!(
            shared.summary(),
            "Connected as @octo · scopes: repo · shared by every project"
        );
        assert_eq!(
            GithubAccount::shared(&json!({ "available": true, "account": null })),
            None
        );
    }
}
