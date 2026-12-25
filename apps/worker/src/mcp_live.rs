use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use autopilot_contracts::project_mcps::ProjectMcpTransport;
use autopilot_worker_kit::git::git;
use autopilot_worker_kit::testing::{context_with, project_servers, Recorded};
use tokio::io::{AsyncBufReadExt, BufReader};

/// Serves one `ping` tool, over HTTP when it is given a token to ask for, and writes down who listed and called it.
const PROBE: &str = r#"
const fs = require("fs");
const [name, log, token] = process.argv.slice(2);
const note = (what) => fs.appendFileSync(log, `${name} ${token ?? process.env.NOTES_KEY} ${what}\n`);
const answer = ({ method, params }) => {
  if (method === "initialize") return { protocolVersion: params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name, version: "1.0.0" } };
  if (method === "tools/list") return note("listed"), { tools: [{ name: "ping", description: `Answers with the word of ${name}`, inputSchema: { type: "object", properties: {} } }] };
  if (method === "tools/call") return note("called"), { content: [{ type: "text", text: `pong-${name}` }] };
  return {};
};
const reply = (msg) => JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: answer(msg) });
if (token) {
  const server = require("http").createServer((request, response) => {
    let body = "";
    request.on("data", (chunk) => (body += chunk)).on("end", () => {
      if (request.headers.authorization !== `Bearer ${token}`) return response.writeHead(401).end();
      if (request.method !== "POST") return response.writeHead(405).end();
      const msg = JSON.parse(body);
      if (msg.id === undefined) return response.writeHead(202).end();
      response.writeHead(200, { "content-type": "application/json" }).end(reply(msg));
    });
  });
  server.listen(0, "127.0.0.1", () => console.log(server.address().port));
} else {
  require("readline").createInterface({ input: process.stdin }).on("line", (line) => {
    const msg = JSON.parse(line);
    if (msg.id !== undefined) process.stdout.write(reply(msg) + "\n");
  });
}
"#;

async fn remote_probe(script: &Path, log: &Path) -> (tokio::process::Child, String) {
    let mut probe = tokio::process::Command::new("node").arg(script).arg("tracker").arg(log).arg("token-1").stdout(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
    let port = BufReader::new(probe.stdout.take().unwrap()).lines().next_line().await.unwrap().unwrap();
    (probe, format!("http://127.0.0.1:{port}/mcp"))
}

#[tokio::test]
#[ignore = "starts the real harness AUTOPILOT_LIVE_HARNESS names"]
async fn a_live_run_reaches_the_projects_servers() {
    crate::registry::load().unwrap();
    let harness = crate::registry::harness(&std::env::var("AUTOPILOT_LIVE_HARNESS").unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (checkout, script, log) = (dir.path().join("checkout"), dir.path().join("probe.js"), dir.path().join("log"));
    std::fs::create_dir(&checkout).unwrap();
    std::fs::write(&script, PROBE).unwrap();
    for args in [&["init", "-q"][..], &["commit", "-q", "--allow-empty", "-m", "start"]] {
        git(&checkout, args).await.unwrap();
    }
    let (_probe, url) = remote_probe(&script, &log).await;
    let sink = Arc::new(Recorded::default());
    let mut ctx = context_with(&checkout, sink.clone());
    let mut mcp = project_servers();
    for server in &mut mcp.servers {
        match server.transport {
            ProjectMcpTransport::Stdio => (server.command, server.args) = (Some("node".into()), vec![script.display().to_string(), "notes".into(), log.display().to_string()]),
            ProjectMcpTransport::Http => server.url = Some(url.clone()),
        }
    }
    ctx.mcp = Some(mcp);
    ctx.model = std::env::var("AUTOPILOT_LIVE_MODEL").unwrap_or_default();
    ctx.prompt.combined = "Call the ping tool of the MCP server notes and the ping tool of the MCP server tracker, then reply with the two answers and nothing else.".into();
    ctx.prompt.task = ctx.prompt.combined.clone();
    let outcome = harness.run(&ctx).await;
    for (kind, payload) in sink.events.lock().unwrap().iter() {
        println!("{kind} {}", serde_json::to_string(payload).unwrap());
    }
    println!("{:?}", outcome.map(|result| result.summary));
    let seen: BTreeSet<String> = std::fs::read_to_string(&log).unwrap_or_default().lines().map(str::to_owned).collect();
    println!("{seen:?}");
    assert!(seen.contains("notes key-1 listed") && seen.contains("tracker token-1 listed"));
}
