//! Autopilot's own MCP server, `ap mcp`, as an entry in a harness's configuration.

use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use autopilot_contracts::project_mcps::ProjectMcpTransport;
use serde_json::{Map, Value};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table};

use crate::command::{output, CommandOptions};
use crate::env::Env;
use crate::mcp::{key_of, RunMcpServer};
use crate::tools::{command_file, RUN_TOOLS_ENV};

pub const NAME: &str = "autopilot";
const HTTP_PATH: &str = "/api/mcp";
const TOML_SERVERS: &str = "mcp_servers";
const CLI_LIMIT: Duration = Duration::from_secs(60);

/// MCP servers by name, each as the harness writes it.
pub type Servers = Map<String, Value>;

/// The entry a user made for Autopilot themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    pub name: String,
    pub http: bool,
}

fn starts_ap(entry: &Value) -> bool {
    let listed = |key: &str| match entry.get(key) {
        Some(Value::String(word)) => vec![word.as_str()],
        Some(Value::Array(words)) => words.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let words = [listed("command"), listed("args")].concat();
    words.windows(2).any(|pair| {
        let program = pair[0].rsplit(['/', '\\']).next().unwrap_or_default();
        matches!(program.trim_end_matches(".cmd"), "ap" | "autopilot") && pair[1] == "mcp"
    })
}

fn reaches_autopilot(name: &str, entry: &Value) -> bool {
    let url = ["url", "httpUrl", "serverUrl"].iter().find_map(|key| entry.get(*key)).and_then(Value::as_str).unwrap_or_default();
    name.to_lowercase().contains(NAME) && url.trim_end_matches('/').ends_with(HTTP_PATH)
}

pub fn own(servers: &Servers) -> Option<Own> {
    let found = |http: bool, is: &dyn Fn(&str, &Value) -> bool| servers.iter().find(|(name, entry)| is(name, entry)).map(|(name, _)| Own { name: name.clone(), http });
    found(false, &|_, entry| starts_ap(entry)).or_else(|| found(true, &reaches_autopilot))
}

pub fn free_name<'a>(taken: impl IntoIterator<Item = &'a String>) -> String {
    key_of(NAME, &taken.into_iter().cloned().collect::<Vec<_>>())
}

pub fn server(name: String, command: &Path) -> RunMcpServer {
    RunMcpServer {
        id: NAME.into(),
        key: name,
        name: "Autopilot".into(),
        transport: ProjectMcpTransport::Stdio,
        command: Some(command.display().to_string()),
        args: vec!["mcp".into()],
        url: None,
        env: Vec::new(),
    }
}

/// The run's own `ap mcp`, under the name the user gave Autopilot so that it takes the place of their entry.
pub fn for_run(tool_env: &Env, servers: &Servers) -> Option<RunMcpServer> {
    let command = command_file(Path::new(tool_env.get(RUN_TOOLS_ENV)?));
    Some(server(own(servers).map_or_else(|| free_name(servers.keys()), |own| own.name), &command))
}

/// Adds a server the way the harness's own `mcp add` does it.
pub async fn add_with_cli(binary: &str, options: &[&str], server: &RunMcpServer) -> anyhow::Result<()> {
    let mut args: Vec<&str> = [&["mcp", "add"], options, &[server.key.as_str(), "--"]].concat();
    args.extend(server.command.as_deref());
    args.extend(server.args.iter().map(String::as_str));
    let home = crate::paths::home_dir();
    let done = output(binary, &args, CommandOptions { cwd: Some(&home), timeout: Some(CLI_LIMIT), ..Default::default() }).await;
    if !done.ok() {
        let said = [done.stderr.trim(), done.stdout.trim(), "it gave no reason"].into_iter().find(|text| !text.is_empty()).unwrap_or_default().to_owned();
        anyhow::bail!("`{binary} mcp add` failed: {said}");
    }
    Ok(())
}

/// A configuration file's text; empty when the user has none.
pub fn read(file: &Path) -> anyhow::Result<String> {
    match std::fs::read_to_string(file) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        text => text.with_context(|| format!("could not read {}", file.display())),
    }
}

/// The servers below `key` in a JSON file, which may hold comments.
pub fn json_servers(file: &Path, key: &str) -> anyhow::Result<Servers> {
    let text = read(file)?;
    let config: Option<Value> = jsonc_parser::parse_to_serde_value(&text, &jsonc_parser::ParseOptions::default()).with_context(|| format!("{} is not JSON", file.display()))?;
    Ok(config.and_then(|config| config.get(key)?.as_object().cloned()).unwrap_or_default())
}

pub fn toml_servers(file: &Path) -> anyhow::Result<Servers> {
    let config: Value = toml_edit::de::from_str(&read(file)?).with_context(|| format!("{} is not TOML", file.display()))?;
    Ok(config.get(TOML_SERVERS).and_then(Value::as_object).cloned().unwrap_or_default())
}

fn toml_entry(server: &RunMcpServer) -> Table {
    let mut entry = Table::new();
    let mut words = |key: &str, words: Map<String, Value>| {
        if !words.is_empty() {
            let words = words.iter().filter_map(|(name, value)| Some((name, value.as_str()?)));
            entry.insert(key, toml_edit::value(words.collect::<InlineTable>()));
        }
    };
    words("env", server.variables());
    words("headers", server.headers());
    if let Some(url) = &server.url {
        entry.insert("url", toml_edit::value(url));
    }
    if let Some(command) = &server.command {
        entry.insert("command", toml_edit::value(command));
        entry.insert("args", toml_edit::value(server.args.iter().collect::<Array>()));
    }
    entry
}

/// The TOML text with these servers in it; everything else stays as the user wrote it.
pub fn with_toml_servers<'a>(text: &str, added: impl IntoIterator<Item = &'a RunMcpServer>) -> anyhow::Result<String> {
    let mut config: DocumentMut = text.parse()?;
    let mut all = Table::new();
    all.set_implicit(true);
    let servers = config.entry(TOML_SERVERS).or_insert(Item::Table(all)).as_table_like_mut().with_context(|| format!("{TOML_SERVERS} is not a table"))?;
    for server in added {
        let mut entry = toml_entry(server);
        if let Some(enabled) = servers.get(&server.key).and_then(|own| own.get("enabled")) {
            entry.insert("enabled", enabled.clone());
        }
        servers.insert(&server.key, Item::Table(entry));
    }
    Ok(config.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn servers(value: Value) -> Servers {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn the_users_own_entry_is_known_by_what_it_starts_or_reaches() {
        for (entry, http) in [
            (json!({ "command": "ap", "args": ["mcp"] }), false),
            (json!({ "command": "/Users/me/.local/bin/ap", "args": ["mcp"] }), false),
            (json!({ "command": ["C:\\bin\\ap.cmd", "mcp"] }), false),
            (json!({ "command": "env", "args": ["AP_TOKEN=x", "autopilot", "mcp"] }), false),
        ] {
            assert_eq!(own(&servers(json!({ "other": { "command": "npx" }, "mine": entry }))), Some(Own { name: "mine".into(), http }));
        }
        let remote = json!({ "url": "http://127.0.0.1:3001/api/mcp" });
        assert_eq!(own(&servers(json!({ "autopilot": remote }))), Some(Own { name: "autopilot".into(), http: true }));
        assert_eq!(own(&servers(json!({ "shop": remote }))), None, "many servers have such a path");
        assert_eq!(own(&servers(json!({ "autopilot": { "command": "npx", "args": ["another-autopilot"] } }))), None);
    }

    #[test]
    fn a_run_takes_the_place_of_the_users_entry_and_never_of_another_server() {
        let env = crate::testing::run_tools();
        let name = |own: Value| for_run(&env, &servers(own)).unwrap().key;
        assert_eq!(name(json!({})), "autopilot");
        assert_eq!(name(json!({ "platform": { "command": "ap", "args": ["mcp"] } })), "platform");
        assert_eq!(name(json!({ "autopilot": { "command": "npx" } })), "autopilot-2");
        let server = for_run(&env, &Servers::new()).unwrap();
        assert_eq!(server.command.unwrap(), command_file(Path::new("/run/bin")).display().to_string());
        assert!(for_run(&Env::new(), &Servers::new()).is_none(), "a run without tools has no ap");
    }

    #[test]
    fn a_toml_file_keeps_its_comments_and_other_servers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        assert!(toml_servers(&file).unwrap().is_empty());
        let mine = "# mine\nmodel = \"x\"\n\n[mcp_servers.docs] # docs\ncommand = \"npx\"\n";
        let added = with_toml_servers(mine, &[server(NAME.into(), Path::new("/my dir/ap"))]).unwrap();
        assert!(added.starts_with(mine), "{added}");
        std::fs::write(&file, &added).unwrap();
        let read = toml_servers(&file).unwrap();
        assert_eq!(read[NAME], json!({ "command": "/my dir/ap", "args": ["mcp"] }));
        assert_eq!(read["docs"]["command"], "npx");

        let off = with_toml_servers("[mcp_servers.autopilot]\nurl = \"http://x/api/mcp\"\nenabled = false\n", &[server(NAME.into(), Path::new("ap"))]).unwrap();
        std::fs::write(&file, off).unwrap();
        assert_eq!(toml_servers(&file).unwrap()[NAME], json!({ "command": "ap", "args": ["mcp"], "enabled": false }));
        assert!(with_toml_servers("not toml", &[server(NAME.into(), Path::new("ap"))]).is_err());
    }

    #[test]
    fn a_json_file_may_hold_comments() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opencode.jsonc");
        assert!(json_servers(&file, "mcp").unwrap().is_empty());
        std::fs::write(&file, "{ // mine\n \"mcp\": { \"docs\": { \"command\": [\"npx\"], }, } }").unwrap();
        assert_eq!(json_servers(&file, "mcp").unwrap()["docs"]["command"][0], "npx");
        std::fs::write(&file, "{ \"mcp\": ").unwrap();
        assert!(json_servers(&file, "mcp").is_err());
    }
}
