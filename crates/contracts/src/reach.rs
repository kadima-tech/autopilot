//! Reach: a run uses another computer without moving there, over a link the control plane relays between the two workers.

use serde::{Deserialize, Serialize};

use crate::devices::DeviceView;
use crate::view;

/// Where both ends of a link connect with a WebSocket, each with its own token.
pub const LINK_ROUTE: &str = "/api/agent/tools/device-links";
/// How often each end of a link lets itself be heard.
pub const LINK_PING_SECONDS: u64 = 10;
/// How long an end may be silent. After that the link is over, and what it started ends.
pub const LINK_SILENCE_SECONDS: u64 = 30;
/// The WebSocket close code of a link the control plane ended; the reason says why.
pub const LINK_OVER_CLOSE: u16 = 4001;
/// The facts a person declares on a computer that agents must ask for before they reach it.
pub const ASK_FIRST_FACTS: [&str; 2] = ["shared", "production"];

/// The declared fact that makes a run ask before it reaches this computer.
pub fn asks_first(device: &DeviceView) -> Option<&'static str> {
    ASK_FIRST_FACTS.into_iter().find(|key| device.facts.iter().any(|fact| fact.key == *key && fact.value != "false"))
}

/// Asks a computer to serve one link for a run on another computer. It connects to `url` and answers with
/// `workspace.exec.result`. What the link starts ends with it.
#[view]
pub struct DeviceLink {
    pub request_id: String,
    pub link_id: String,
    /// A path on the control plane.
    pub url: String,
    /// Works once.
    pub token: String,
    pub run_id: String,
    /// The lease the link belongs to. Links of the run's other leases end before this one is served.
    pub lease_id: String,
    /// Only the phones the run holds on this computer, not the computer itself.
    pub phones_only: bool,
}

/// An Android phone the run holds on another computer; `adb` in the run reaches it over a link.
#[view(derive(Eq))]
pub struct FarPhone {
    /// The lease whose run holds the phone.
    pub lease_id: String,
    /// Its serial number, or the name of an emulator; what `adb` in the run calls it.
    pub hardware_id: String,
    /// What `adb` on its own computer calls it.
    pub address: String,
    /// The id of the computer it is on.
    pub device_id: String,
    /// That computer's name.
    pub computer: String,
}

/// The size of a terminal, in characters.
#[view(derive(Eq, Copy))]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// What the run's end asks for as it opens a stream in a link; the other end answers with a `ReachAnswer`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ReachAsk {
    /// Runs a command; `ReachFrame`s follow both ways.
    Exec { command: ReachCommand, cwd: Option<String>, terminal: Option<TerminalSize> },
    /// Takes a file or folder, as a tar archive in frames.
    Put { path: String, name: String, folder: bool },
    /// Sends a file or folder, as a tar archive in frames.
    Get { path: String },
    /// Connects to a port that only listens on the other computer itself. Plain bytes follow.
    Port { port: u16 },
    /// Connects to the run's own adb address there. Plain bytes follow.
    Adb,
    /// Listens on a port there, any free one for 0, until the stream ends. Each connection comes back as a stream that starts with a `ReachBack`.
    Listen { port: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReachCommand {
    /// The user's own shell, as when they log in.
    Shell,
    /// A line for the system's shell.
    Line(String),
    /// A program and its arguments.
    Program(Vec<String>),
}

/// The first answer on a stream.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReachAnswer {
    /// Why it cannot be done; everything went well without it.
    pub problem: Option<String>,
    /// `listen`: the port.
    pub port: Option<u16>,
    /// `get`: the name of what comes, and whether it is a folder.
    pub name: Option<String>,
    pub folder: bool,
}

/// Starts a stream for a connection to a port that `listen` opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReachBack {
    pub port: u16,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_ask_reads_the_same_on_a_worker_of_another_version() {
        let ask = ReachAsk::Exec { command: ReachCommand::Line("ls".into()), cwd: None, terminal: Some(TerminalSize { cols: 80, rows: 24 }) };
        assert_eq!(json!(ask), json!({ "type": "exec", "command": { "line": "ls" }, "cwd": null, "terminal": { "cols": 80, "rows": 24 } }));
        assert_eq!(serde_json::from_value::<ReachAsk>(json!({ "type": "port", "port": 8080, "later": true })).unwrap(), ReachAsk::Port { port: 8080 });
        assert_eq!(json!(ReachAsk::Adb), json!({ "type": "adb" }));
        assert_eq!(serde_json::from_value::<ReachAnswer>(json!({ "port": 5 })).unwrap(), ReachAnswer { port: Some(5), ..Default::default() });
    }
}
