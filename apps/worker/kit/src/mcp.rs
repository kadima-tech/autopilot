use autopilot_contracts::harness_credentials::open_sealed_value;
use autopilot_contracts::project_mcps::{LeaseMcp, ProjectMcpTransport};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::autopilot_mcp::{self, Servers};
use crate::env::Env;

pub const UNREACHABLE: &str = "Server not reachable";

#[derive(Clone)]
pub struct RunMcpServer {
    pub id: String,
    pub key: String,
    pub name: String,
    pub transport: ProjectMcpTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env: Vec<(String, String)>,
}

impl std::fmt::Debug for RunMcpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.env.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("RunMcpServer").field("key", &self.key).field("env", &names).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunMcp {
    pub servers: Vec<RunMcpServer>,
    pub skipped: Vec<String>,
    /// Autopilot's own server, which is not one of the project's.
    pub autopilot: Option<RunMcpServer>,
}

pub(crate) fn key_of(name: &str, taken: &[String]) -> String {
    let mut base: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' })
        .collect();
    base = base.trim_matches('-').to_owned();
    if base.is_empty() {
        base = "mcp".into();
    }
    let mut key = base.clone();
    let mut n = 2;
    while taken.contains(&key) {
        key = format!("{base}-{n}");
        n += 1;
    }
    key
}

impl RunMcp {
    pub fn open(lease: &LeaseMcp, secret_key: &str) -> Self {
        let secrets: HashMap<String, String> = lease
            .secrets
            .as_ref()
            .and_then(|sealed| open_sealed_value(sealed, secret_key).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut run = RunMcp::default();
        let mut taken = Vec::new();
        for server in &lease.servers {
            let env: Option<Vec<(String, String)>> =
                server.env.iter().map(|entry| Some((entry.name.clone(), secrets.get(&entry.secret)?.clone()))).collect();
            let Some(env) = env else {
                run.skipped.push(server.name.clone());
                continue;
            };
            let key = key_of(&server.name, &taken);
            taken.push(key.clone());
            run.servers.push(RunMcpServer {
                id: server.id.clone(),
                key,
                name: server.name.clone(),
                transport: server.transport,
                command: server.command.clone(),
                args: server.args.clone(),
                url: server.url.clone(),
                env,
            });
        }
        run
    }

    /// The project's servers and the run's own `ap mcp`, beside what the user's configuration already has.
    pub fn of_run(project: Option<&RunMcp>, tool_env: &Env, own: &Servers) -> Self {
        let mut run = project.cloned().unwrap_or_default();
        run.autopilot = autopilot_mcp::for_run(tool_env, own).map(|mut server| {
            let project: Vec<String> = run.servers.iter().map(|server| server.key.clone()).collect();
            if project.contains(&server.key) {
                server.key = autopilot_mcp::free_name(project.iter().chain(own.keys()));
            }
            server
        });
        run
    }

    fn all(&self) -> impl Iterator<Item = &RunMcpServer> {
        self.servers.iter().chain(&self.autopilot)
    }

    pub fn secrets(&self) -> impl Iterator<Item = &str> {
        self.servers.iter().flat_map(|server| server.env.iter().map(|(_, value)| value.as_str()))
    }

    pub fn summary(&self) -> String {
        let names: Vec<&str> = self.servers.iter().map(|server| server.name.as_str()).collect();
        let mut line = if names.is_empty() {
            "No project MCP servers are granted to this agent.".to_owned()
        } else {
            format!("Project MCP servers for this agent: {}.", names.join(", "))
        };
        if !self.skipped.is_empty() {
            line.push_str(&format!(" Left out, their credentials could not be opened on this computer: {}.", self.skipped.join(", ")));
        }
        line
    }

    pub fn claude_config(&self) -> Value {
        let mut servers = Map::new();
        for server in self.all() {
            let entry = match server.transport {
                ProjectMcpTransport::Stdio => {
                    let env: Map<String, Value> = server.env.iter().map(|(name, value)| (name.clone(), Value::String(value.clone()))).collect();
                    json!({ "type": "stdio", "command": server.command.clone().unwrap_or_default(), "args": server.args, "env": env })
                }
                ProjectMcpTransport::Http => {
                    let mut entry = json!({ "type": "http", "url": server.url.clone().unwrap_or_default() });
                    if let Some((_, token)) = server.env.first() {
                        entry["headers"] = json!({ "Authorization": format!("Bearer {token}") });
                    }
                    entry
                }
            };
            servers.insert(server.key.clone(), entry);
        }
        json!({ "mcpServers": servers })
    }

    pub async fn claude_args(&self, dir: &std::path::Path) -> anyhow::Result<Vec<String>> {
        let file = dir.join("autopilot-mcp.json");
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut handle = options.open(&file).await?;
        // A file left from an earlier run keeps its mode.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).await?;
        }
        tokio::io::AsyncWriteExt::write_all(&mut handle, self.claude_config().to_string().as_bytes()).await?;
        Ok(vec!["--mcp-config".into(), file.display().to_string()])
    }

    pub fn codex_args(&self) -> Vec<String> {
        let toml = |value: &str| serde_json::to_string(value).unwrap_or_default();
        let list = |values: &[String]| format!("[{}]", values.iter().map(|value| toml(value)).collect::<Vec<_>>().join(","));
        let mut args = Vec::new();
        for server in self.all() {
            let at = format!("mcp_servers.{}", server.key);
            match server.transport {
                ProjectMcpTransport::Stdio => {
                    args.extend(["-c".into(), format!("{at}.command={}", toml(server.command.as_deref().unwrap_or_default()))]);
                    args.extend(["-c".into(), format!("{at}.args={}", list(&server.args))]);
                    if !server.env.is_empty() {
                        let names: Vec<String> = server.env.iter().map(|(name, _)| name.clone()).collect();
                        args.extend(["-c".into(), format!("{at}.env_vars={}", list(&names))]);
                    }
                    if self.autopilot.as_ref().is_some_and(|own| own.key == server.key) {
                        // With approvals set to never, Codex refuses a tool that would ask; the platform checks each call itself.
                        args.extend(["-c".into(), format!("{at}.default_tools_approval_mode={}", toml("approve"))]);
                    }
                }
                ProjectMcpTransport::Http => {
                    args.extend(["-c".into(), format!("{at}.url={}", toml(server.url.as_deref().unwrap_or_default()))]);
                    if let Some((name, _)) = server.env.first() {
                        args.extend(["-c".into(), format!("{at}.bearer_token_env_var={}", toml(name))]);
                    }
                }
            }
        }
        args
    }

    pub fn codex_env(&self) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = Vec::new();
        for (name, value) in self.servers.iter().flat_map(|server| server.env.iter()) {
            if !env.iter().any(|(seen, _)| seen == name) {
                env.push((name.clone(), value.clone()));
            }
        }
        env
    }

    pub fn claude_report(&self, listed: &Value) -> Option<Value> {
        let statuses: HashMap<&str, &str> = listed
            .as_array()?
            .iter()
            .filter_map(|entry| Some((entry.get("name")?.as_str()?, entry.get("status")?.as_str()?)))
            .collect();
        let mut reports = Vec::new();
        let mut failed = Vec::new();
        for server in &self.servers {
            let Some(status) = statuses.get(server.key.as_str()) else { continue };
            let error = match *status {
                "connected" => None,
                "failed" => Some(UNREACHABLE),
                _ => continue,
            };
            if error.is_some() {
                failed.push(server.name.as_str());
            }
            reports.push(json!({ "id": server.id, "error": error }));
        }
        if reports.is_empty() {
            return None;
        }
        let message = if failed.is_empty() {
            "Project MCP servers started.".to_owned()
        } else {
            format!("Project MCP servers that did not start: {}.", failed.join(", "))
        };
        Some(json!({ "message": message, "mcp": reports }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::harness_credentials::{seal_bytes_for_recipient, sealed_box_public_key};
    use base64::Engine;

    fn keys(seed: u8) -> (String, String) {
        (base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([seed; 32]), sealed_box_public_key(&[seed; 32]))
    }
    use autopilot_contracts::project_mcps::{LeaseMcpEnv, LeaseMcpServer};

    fn lease(secrets: Option<autopilot_contracts::harness_credentials::SealedBoxEnvelope>) -> LeaseMcp {
        LeaseMcp {
            servers: vec![
                LeaseMcpServer {
                    id: "pmcp_1".into(),
                    name: "GitHub".into(),
                    transport: ProjectMcpTransport::Stdio,
                    command: Some("npx".into()),
                    args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                    url: None,
                    env: vec![LeaseMcpEnv { name: "GITHUB_TOKEN".into(), secret: "AUTOPILOT_MCP_1_GITHUB_TOKEN".into() }],
                },
                LeaseMcpServer {
                    id: "pmcp_2".into(),
                    name: "Docs search".into(),
                    transport: ProjectMcpTransport::Http,
                    command: None,
                    args: vec![],
                    url: Some("https://docs.example/mcp".into()),
                    env: vec![],
                },
            ],
            secrets,
        }
    }

    fn sealed(public_key: &str) -> autopilot_contracts::harness_credentials::SealedBoxEnvelope {
        seal_bytes_for_recipient(br#"{"AUTOPILOT_MCP_1_GITHUB_TOKEN":"ghp_secret"}"#, public_key, None).unwrap()
    }

    #[test]
    fn opens_the_sealed_credentials_and_names_each_server_once() {
        let (secret, public) = keys(7);
        let run = RunMcp::open(&lease(Some(sealed(&public))), &secret);
        assert_eq!(run.servers.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), ["github", "docs-search"]);
        assert_eq!(run.secrets().collect::<Vec<_>>(), ["ghp_secret"]);
        assert!(run.skipped.is_empty());
        assert!(!format!("{:?}", run).contains("ghp_secret"));
    }

    #[test]
    fn a_server_whose_credentials_cannot_be_opened_is_left_out() {
        let (_, public) = keys(7);
        let (other_secret, _) = keys(8);
        let run = RunMcp::open(&lease(Some(sealed(&public))), &other_secret);
        assert_eq!(run.servers.len(), 1);
        assert_eq!(run.skipped, ["GitHub"]);
        assert!(run.summary().contains("Left out"));
    }

    #[test]
    fn claude_gets_exactly_the_granted_servers() {
        let (secret, public) = keys(7);
        let config = RunMcp::open(&lease(Some(sealed(&public))), &secret).claude_config();
        assert_eq!(config["mcpServers"]["github"]["command"], "npx");
        assert_eq!(config["mcpServers"]["github"]["env"]["GITHUB_TOKEN"], "ghp_secret");
        assert_eq!(config["mcpServers"]["docs-search"]["url"], "https://docs.example/mcp");
        assert_eq!(config["mcpServers"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn codex_adds_the_project_servers_to_the_users_own_and_keeps_values_off_the_command_line() {
        let (secret, public) = keys(7);
        let run = RunMcp::open(&lease(Some(sealed(&public))), &secret);
        let args = run.codex_args();
        assert!(!args.contains(&"mcp_servers={}".to_owned()), "the user's servers stay");
        assert!(args.contains(&"mcp_servers.github.env_vars=[\"GITHUB_TOKEN\"]".to_owned()));
        assert!(args.contains(&"mcp_servers.docs-search.url=\"https://docs.example/mcp\"".to_owned()));
        assert!(!args.iter().any(|arg| arg.contains("ghp_secret")));
        assert_eq!(run.codex_env(), [("GITHUB_TOKEN".to_owned(), "ghp_secret".to_owned())]);
    }

    #[test]
    fn a_run_also_gets_autopilots_own_server_and_only_that_one_is_approved_beforehand() {
        let tool_env = Env::from([(crate::tools::RUN_TOOLS_ENV.to_owned(), "/run/bin".to_owned())]);
        let mut lease = lease(None);
        lease.servers.remove(0);
        let run = RunMcp::of_run(Some(&RunMcp::open(&lease, "")), &tool_env, &Servers::new());
        assert_eq!(run.claude_config()["mcpServers"]["autopilot"]["args"], json!(["mcp"]));
        let args = run.codex_args();
        assert!(args.iter().any(|arg| arg.starts_with("mcp_servers.autopilot.command=")));
        let approved: Vec<&String> = args.iter().filter(|arg| arg.contains("approval_mode")).collect();
        assert_eq!(approved, ["mcp_servers.autopilot.default_tools_approval_mode=\"approve\""]);
        assert!(!run.summary().contains("Autopilot"), "it is not one of the project's");

        lease.servers[0].name = "Autopilot".into();
        let run = RunMcp::of_run(Some(&RunMcp::open(&lease, "")), &tool_env, &Servers::new());
        assert_eq!(run.claude_config()["mcpServers"]["autopilot"]["url"], "https://docs.example/mcp");
        assert_eq!(run.autopilot.unwrap().key, "autopilot-2");
    }

    #[test]
    fn an_http_server_given_a_token_sends_it_as_a_bearer_to_both_harnesses() {
        let (secret, public) = keys(7);
        let lease = LeaseMcp {
            servers: vec![LeaseMcpServer {
                id: "pmcp_3".into(),
                name: "Tracker".into(),
                transport: ProjectMcpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://mcp.example/mcp".into()),
                env: vec![LeaseMcpEnv { name: "AUTOPILOT_MCP_1_OAUTH_TOKEN".into(), secret: "AUTOPILOT_MCP_1_OAUTH_TOKEN".into() }],
            }],
            secrets: Some(seal_bytes_for_recipient(br#"{"AUTOPILOT_MCP_1_OAUTH_TOKEN":"at_1"}"#, &public, None).unwrap()),
        };
        let run = RunMcp::open(&lease, &secret);
        assert_eq!(run.claude_config()["mcpServers"]["tracker"]["headers"]["Authorization"], "Bearer at_1");
        let args = run.codex_args();
        assert!(args.contains(&"mcp_servers.tracker.bearer_token_env_var=\"AUTOPILOT_MCP_1_OAUTH_TOKEN\"".to_owned()));
        assert!(!args.iter().any(|arg| arg.contains("at_1")));
        assert_eq!(run.secrets().collect::<Vec<_>>(), ["at_1"]);
    }

    #[test]
    fn claude_init_reports_which_servers_started() {
        let (secret, public) = keys(7);
        let run = RunMcp::open(&lease(Some(sealed(&public))), &secret);
        let report = run
            .claude_report(&json!([{ "name": "github", "status": "failed" }, { "name": "docs-search", "status": "connected" }, { "name": "other", "status": "failed" }]))
            .unwrap();
        assert_eq!(report["mcp"], json!([{ "id": "pmcp_1", "error": UNREACHABLE }, { "id": "pmcp_2", "error": null }]));
        assert!(report["message"].as_str().unwrap().contains("GitHub"));
        assert!(run.claude_report(&json!([{ "name": "github", "status": "pending" }])).is_none());
    }
}
