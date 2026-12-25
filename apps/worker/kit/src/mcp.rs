use autopilot_contracts::harness_credentials::open_sealed_value;
use autopilot_contracts::project_mcps::{LeaseMcp, ProjectMcpTransport};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::autopilot_mcp::{self, Servers};
use crate::context::AdapterContext;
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

/// The most DeepSeek takes; a longer one leaves less of a tool's name everywhere.
const KEY_LENGTH: usize = 32;

/// A free name every harness takes: it starts with a letter and has no `__`, which stands between a server and its tool.
pub(crate) fn key_of(name: &str, taken: &[String]) -> String {
    let separator = |c: char| c == '-' || c == '_';
    let mut base = String::new();
    for c in name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }) {
        if !(separator(c) && base.ends_with(separator)) {
            base.push(c);
        }
    }
    let mut base = base.trim_matches(separator).to_owned();
    if !base.starts_with(|c: char| c.is_ascii_alphabetic()) {
        base = format!("mcp-{base}").trim_end_matches('-').to_owned();
    }
    let numbered = |suffix: &str| {
        let kept: String = base.chars().take(KEY_LENGTH - suffix.len()).collect();
        kept.trim_end_matches(separator).to_owned() + suffix
    };
    let mut key = numbered("");
    let mut n = 2;
    while taken.contains(&key) {
        key = numbered(&format!("-{n}"));
        n += 1;
    }
    key
}

impl RunMcpServer {
    /// The variable and the token a remote server is given.
    pub fn bearer(&self) -> Option<&(String, String)> {
        self.env.first().filter(|_| self.transport == ProjectMcpTransport::Http)
    }

    /// The command and its arguments.
    pub fn command_line(&self) -> Vec<&str> {
        self.command.iter().chain(&self.args).map(String::as_str).collect()
    }

    /// The headers a remote server is sent.
    pub fn headers(&self) -> Map<String, Value> {
        self.bearer().map(|(_, token)| ("Authorization".to_owned(), format!("Bearer {token}").into())).into_iter().collect()
    }

    /// The variables a command is started with.
    pub fn variables(&self) -> Map<String, Value> {
        let local = self.transport == ProjectMcpTransport::Stdio;
        self.env.iter().filter(|_| local).map(|(name, value)| (name.clone(), value.clone().into())).collect()
    }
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

    /// The servers this run adds to the user's own, whose names stay theirs: the project's for the agent's role, and the run's `ap mcp`.
    pub fn for_run(ctx: &AdapterContext, tool_env: &Env, own: &Servers) -> Self {
        let mut run = ctx.mcp.clone().unwrap_or_default();
        run.keep_clear_of(own.keys());
        run.autopilot = autopilot_mcp::for_run(tool_env, own).map(|mut server| {
            if run.servers.iter().any(|project| project.key == server.key) {
                server.key = autopilot_mcp::free_name(run.servers.iter().map(|server| &server.key).chain(own.keys()));
            }
            server
        });
        if ctx.mcp.is_some() {
            ctx.progress(run.summary());
        }
        run
    }

    /// Gives a project's server that has one of these names another one.
    pub fn keep_clear_of<'a>(&mut self, names: impl IntoIterator<Item = &'a String>) {
        let mut taken: Vec<String> = names.into_iter().cloned().chain(self.autopilot.iter().map(|server| server.key.clone())).collect();
        for server in &mut self.servers {
            if taken.contains(&server.key) {
                server.key = key_of(&server.name, &taken);
            }
            taken.push(server.key.clone());
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &RunMcpServer> {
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
                ProjectMcpTransport::Stdio => json!({ "type": "stdio", "command": server.command, "args": server.args, "env": server.variables() }),
                ProjectMcpTransport::Http => json!({ "type": "http", "url": server.url, "headers": server.headers() }),
            };
            servers.insert(server.key.clone(), entry);
        }
        json!({ "mcpServers": servers })
    }

    pub fn claude_args(&self, dir: &std::path::Path) -> anyhow::Result<Vec<String>> {
        let file = dir.join("autopilot-mcp.json");
        crate::private_file::write(&file, self.claude_config().to_string().as_bytes())?;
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
                    if let Some((name, _)) = server.bearer() {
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

    /// What the harness said of the project's servers: `started` answers for one by its name, or not at all.
    pub fn start_report(&self, started: impl Fn(&str) -> Option<bool>) -> Option<Value> {
        let mut reports = Vec::new();
        let mut failed = Vec::new();
        for server in &self.servers {
            let Some(started) = started(&server.key) else { continue };
            if !started {
                failed.push(server.name.as_str());
            }
            reports.push(json!({ "id": server.id, "error": (!started).then_some(UNREACHABLE) }));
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

    fn for_run(lease: &LeaseMcp, tool_env: &Env, own: Value) -> RunMcp {
        let mut ctx = crate::testing::context(std::path::Path::new("/work"));
        ctx.mcp = Some(RunMcp::open(lease, ""));
        RunMcp::for_run(&ctx, tool_env, own.as_object().unwrap())
    }

    #[test]
    fn a_projects_server_never_takes_the_name_of_one_of_the_users() {
        let mut lease = lease(None);
        lease.servers.remove(0);
        lease.servers.push(LeaseMcpServer { id: "pmcp_3".into(), name: "Docs-search 2".into(), ..lease.servers[0].clone() });
        let mut run = for_run(&lease, &Env::new(), json!({ "docs-search": { "command": "mine" } }));
        let keys = |run: &RunMcp| run.servers.iter().map(|server| server.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(&run), ["docs-search-2", "docs-search-2-2"]);
        run.keep_clear_of(&["docs-search-2".to_owned()]);
        assert_eq!(keys(&run), ["docs-search", "docs-search-2-2"]);
    }

    #[test]
    fn a_servers_name_is_one_every_harness_takes() {
        for (name, key) in [
            (" Docs  search! ", "docs-search"),
            ("my_server", "my_server"),
            ("a__b_-_c_", "a_b_c"),
            ("1Password", "mcp-1password"),
            ("文書", "mcp"),
            ("a server whose name is much longer than that", "a-server-whose-name-is-much-long"),
        ] {
            assert_eq!(key_of(name, &[]), key);
        }
        let long = "a-server-whose-name-is-much-long".to_owned();
        assert_eq!(key_of(&long, std::slice::from_ref(&long)), "a-server-whose-name-is-much-lo-2");
    }

    #[test]
    fn a_run_also_gets_autopilots_own_server_and_only_that_one_is_approved_beforehand() {
        let tool_env = crate::testing::run_tools();
        let mut lease = lease(None);
        lease.servers.remove(0);
        let run = for_run(&lease, &tool_env, json!({}));
        assert_eq!(run.claude_config()["mcpServers"]["autopilot"]["args"], json!(["mcp"]));
        let args = run.codex_args();
        assert!(args.iter().any(|arg| arg.starts_with("mcp_servers.autopilot.command=")));
        let approved: Vec<&String> = args.iter().filter(|arg| arg.contains("approval_mode")).collect();
        assert_eq!(approved, ["mcp_servers.autopilot.default_tools_approval_mode=\"approve\""]);
        assert!(!run.summary().contains("Autopilot"), "it is not one of the project's");

        lease.servers[0].name = "Autopilot".into();
        let run = for_run(&lease, &tool_env, json!({}));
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
    fn a_report_names_only_the_servers_the_harness_spoke_of() {
        let (secret, public) = keys(7);
        let run = RunMcp::open(&lease(Some(sealed(&public))), &secret);
        let report = run.start_report(|key| Some(key != "github")).unwrap();
        assert_eq!(report["mcp"], json!([{ "id": "pmcp_1", "error": UNREACHABLE }, { "id": "pmcp_2", "error": null }]));
        assert_eq!(report["message"], "Project MCP servers that did not start: GitHub.");
        let report = run.start_report(|key| (key == "github").then_some(true)).unwrap();
        assert_eq!(report["mcp"], json!([{ "id": "pmcp_1", "error": null }]));
        assert!(run.start_report(|_| None).is_none());
    }
}
