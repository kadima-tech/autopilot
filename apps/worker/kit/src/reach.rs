//! Links from a run to another computer.

use std::sync::Arc;
use std::time::Duration;

use autopilot_reach::mux::{Mux, Stream};
use autopilot_reach::wire::{self, End};
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::tools::ap::{call, Platform};
use crate::tools::json_text;

const DIAL_LIMIT: Duration = Duration::from_secs(15);
/// Shorter than a harness lets a command run, so the user's answer is waited for but the command is never killed.
const ANSWER_WAIT: Duration = Duration::from_secs(100);
const ASK_AGAIN: Duration = Duration::from_secs(2);

/// Connects to one end of a link on the control plane.
pub async fn dial(control: &str, path: &str, token: &str) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    let url = format!("{}{path}", control.trim_end_matches('/'));
    let failed = |err: tokio_tungstenite::tungstenite::Error| format!("could not connect to Autopilot for this: {err}");
    let mut request = url.replacen("http", "ws", 1).into_client_request().map_err(failed)?;
    let bearer = format!("Bearer {token}").parse().map_err(|_| "Autopilot gave an unreadable token".to_owned())?;
    request.headers_mut().insert("authorization", bearer);
    match tokio::time::timeout(DIAL_LIMIT, tokio_tungstenite::connect_async(request)).await {
        Ok(connected) => connected.map(|(socket, _)| socket).map_err(failed),
        Err(_) => Err("Autopilot did not answer in time".into()),
    }
}

/// Another computer as a run reaches it. It is connected when it is first needed, and again when the connection was lost.
pub struct Reach {
    platform: Platform,
    device: String,
    phones_only: bool,
    returned: Option<Arc<dyn Fn(Stream) + Send + Sync>>,
    open: Mutex<Option<Mux>>,
}

impl Reach {
    pub fn new(platform: Platform, device: &str) -> Reach {
        Reach { platform, device: device.to_owned(), phones_only: false, returned: None, open: Mutex::default() }
    }

    /// Only the phones the run holds on that computer.
    pub fn to_phones(platform: Platform, device: &str) -> Reach {
        Reach { phones_only: true, ..Reach::new(platform, device) }
    }

    /// Takes the streams the other computer opens, for ports it listens on.
    pub fn taking(self, returned: Arc<dyn Fn(Stream) + Send + Sync>) -> Reach {
        Reach { returned: Some(returned), ..self }
    }

    pub async fn link(&self) -> Result<Mux, String> {
        let mut open = self.open.lock().await;
        if let Some(link) = open.as_ref().filter(|link| !link.end.is_over()) {
            return Ok(link.clone());
        }
        let link = self.connect().await?;
        *open = Some(link.clone());
        Ok(link)
    }

    async fn connect(&self) -> Result<Mux, String> {
        let until = tokio::time::Instant::now() + ANSWER_WAIT;
        let mut told = false;
        let place = loop {
            let answer = call(&self.platform, "link_device", json!({ "device": self.device, "phones": self.phones_only })).await?;
            if json_text(&answer, "status") != "waiting" {
                break answer;
            }
            let message = json_text(&answer, "message");
            if tokio::time::Instant::now() >= until {
                return Err(format!("{message} Run the same command again to wait for the answer."));
            }
            if !std::mem::replace(&mut told, true) {
                eprintln!("ap: {message}");
            }
            tokio::time::sleep(ASK_AGAIN).await;
        };
        let socket = dial(&self.platform.at(""), &json_text(&place, "url"), &json_text(&place, "linkToken")).await?;
        let (link, mut streams) = Mux::new(wire::socket(socket, End::default()), true);
        if let Some(returned) = self.returned.clone() {
            tokio::spawn(async move {
                while let Some(stream) = streams.recv().await {
                    returned(stream);
                }
            });
        }
        Ok(link)
    }
}
