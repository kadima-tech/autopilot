//! Where the browser returns from an OAuth MCP server's sign-in.
//!
//! Providers return a sign-in only to an https address or to localhost
//! (Amplitude: "http is only allowed for hosts with suffix localhost";
//! Linear, Notion, Cloudflare and Vercel refuse a LAN http address at
//! registration). The API may be reached on a LAN name over plain http, or
//! in the cloud on an https address a provider has not approved, but the
//! browser always runs on this computer. So the app listens on its own
//! loopback, `http://localhost:<port>` (RFC 8252 §7.3), for the one return,
//! and relays its query to the API's callback, which exchanges the code with
//! the PKCE verifier it kept. The browser is shown the API's answer. The
//! listener lives until that return, a newer sign-in, or the API's sign-in
//! window ends.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::api::ApiClient;

/// The port the app listens on when it is free, so the redirect address is
/// stable: a provider without dynamic registration can be given it once.
pub const MCP_OAUTH_LOOPBACK_PORT: u16 = 47311;
/// The path the browser returns to on the loopback.
pub const MCP_OAUTH_LOOPBACK_PATH: &str = "/mcp-oauth/callback";
/// The API's callback the return is relayed to (`MCP_OAUTH_CALLBACK_PATH`).
const API_CALLBACK_PATH: &str = "/api/mcp-oauth/callback";
/// As long as the API keeps a started sign-in.
const WAIT: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_millis(100);
const REQUEST_MAX: usize = 16 * 1024;

/// Bumped by every sign-in, so an older listener steps aside for the newest.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The loopback redirect address on `port`.
pub fn loopback_redirect_uri(port: u16) -> String {
    format!("http://localhost:{port}{MCP_OAUTH_LOOPBACK_PATH}")
}

/// The query of a browser request for the loopback callback, from its
/// request line (`GET /mcp-oauth/callback?code=…&state=… HTTP/1.1`). `None`
/// for any other request, such as the browser asking for a favicon.
pub fn callback_query(request_line: &str) -> Option<&str> {
    let mut parts = request_line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    (path == MCP_OAUTH_LOOPBACK_PATH).then_some(query)
}

/// The add form's hint under an OAuth server's client id.
pub fn client_id_hint() -> String {
    format!(
        "Usually left empty: Autopilot registers itself with the server. If the provider asks for a redirect URL for the client ID, give it {}. After saving, the browser opens to sign in, and the tokens go to the credential store.",
        loopback_redirect_uri(MCP_OAUTH_LOOPBACK_PORT)
    )
}

/// The drawer's note under an OAuth server's sign-in buttons.
pub const SIGN_IN_NOTE: &str = "Sign-in opens in your browser and returns to this app on localhost, so keep Autopilot open until the browser says the server is connected. The tokens are kept in the credential store and are never shown here, in chat or to agents beyond the run that uses them.";

/// Why the app could not listen, in words for the MCPs tab.
pub fn listen_problem(error: &io::Error) -> String {
    format!(
        "Autopilot could not listen on localhost for the sign-in to return ({error}). Close what uses port {MCP_OAUTH_LOOPBACK_PORT} on this computer, then sign in again."
    )
}

/// A loopback listener for one sign-in, opened before the sign-in starts so
/// its address can be given to the provider.
pub struct OAuthRelay {
    listeners: Vec<TcpListener>,
    port: u16,
    generation: u64,
}

impl OAuthRelay {
    /// Listen on the loopback, at the stable port when it is free (waiting
    /// briefly for an older sign-in's listener to let it go), else any port.
    /// Both IPv4 and IPv6 loopbacks, since `localhost` may resolve to either.
    pub fn open() -> io::Result<Self> {
        let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let deadline = Instant::now() + POLL * 4;
        let first = loop {
            match TcpListener::bind(("127.0.0.1", MCP_OAUTH_LOOPBACK_PORT)) {
                Ok(listener) => break listener,
                Err(_) if Instant::now() < deadline => std::thread::sleep(POLL / 2),
                Err(_) => break TcpListener::bind(("127.0.0.1", 0))?,
            }
        };
        let port = first.local_addr()?.port();
        let mut listeners = vec![first];
        if let Ok(v6) = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port))) {
            listeners.push(v6);
        }
        for listener in &listeners {
            listener.set_nonblocking(true)?;
        }
        Ok(Self {
            listeners,
            port,
            generation,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The address the provider returns the browser to.
    pub fn redirect_uri(&self) -> String {
        loopback_redirect_uri(self.port)
    }

    /// Wait in the background for the browser, relay its return to `client`'s
    /// API, and show the browser the API's answer.
    pub fn spawn(self, client: ApiClient) {
        std::thread::Builder::new()
            .name("mcp-oauth-relay".to_owned())
            .spawn(move || self.serve(&client, WAIT))
            .ok();
    }

    /// Answer requests until the callback comes, a newer sign-in starts or
    /// `wait` passes. Whether the callback came.
    pub fn serve(self, client: &ApiClient, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline && GENERATION.load(Ordering::SeqCst) == self.generation {
            let mut idle = true;
            for listener in &self.listeners {
                if let Ok((stream, _)) = listener.accept() {
                    idle = false;
                    if answer(stream, client) {
                        return true;
                    }
                }
            }
            if idle {
                std::thread::sleep(POLL);
            }
        }
        false
    }
}

/// Answer one browser request; whether it was the callback.
fn answer(mut stream: TcpStream, client: &ApiClient) -> bool {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    let mut reader = BufReader::new((&stream).take(REQUEST_MAX as u64));
    if reader.read_line(&mut line).is_err() {
        return false;
    }
    // The rest of the head is not needed; read it so the browser is not cut off mid-request.
    let mut rest = String::new();
    while reader.read_line(&mut rest).is_ok_and(|n| n > 0) && rest != "\r\n" {
        rest.clear();
    }
    let Some(query) = callback_query(line.trim_end()) else {
        let _ = respond(&mut stream, "404 Not Found", "text/plain", "Not found");
        return false;
    };
    let (status, page) = relay(client, query);
    let _ = respond(&mut stream, &status, "text/html; charset=utf-8", &page);
    true
}

/// The API's answer to the return: its status line and page.
fn relay(client: &ApiClient, query: &str) -> (String, String) {
    let path = if query.is_empty() {
        API_CALLBACK_PATH.to_owned()
    } else {
        format!("{API_CALLBACK_PATH}?{query}")
    };
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build();
    let response = match client.request_on(&agent, "GET", &path).call() {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(error) => {
            return (
                "502 Bad Gateway".to_owned(),
                format!(
                    "<!doctype html><meta charset=\"utf-8\"><title>Sign-in did not complete</title><h1>Sign-in did not complete</h1><p>Autopilot could not reach its API at {} to finish the sign-in ({}). Start the sign-in again from the MCPs tab.</p>",
                    escape(client.base()),
                    escape(&error.to_string())
                ),
            )
        }
    };
    let status = format!("{} {}", response.status(), response.status_text());
    (status, response.into_string().unwrap_or_default())
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The listeners share the port and the generation, so their tests take turns.
    static TURN: Mutex<()> = Mutex::new(());

    #[test]
    fn only_the_callback_path_is_relayed() {
        assert_eq!(
            callback_query("GET /mcp-oauth/callback?code=c&state=s HTTP/1.1"),
            Some("code=c&state=s")
        );
        assert_eq!(callback_query("GET /mcp-oauth/callback HTTP/1.1"), Some(""));
        assert_eq!(callback_query("GET /favicon.ico HTTP/1.1"), None);
        assert_eq!(
            callback_query("POST /mcp-oauth/callback?code=c HTTP/1.1"),
            None
        );
        assert_eq!(callback_query(""), None);
    }

    #[test]
    fn the_redirect_is_plain_http_on_localhost() {
        assert_eq!(
            loopback_redirect_uri(47311),
            "http://localhost:47311/mcp-oauth/callback"
        );
    }

    #[test]
    fn the_browser_return_is_relayed_to_the_api_callback_and_shown_its_page() {
        let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (base, requests) =
            crate::api::tests::serve(vec!["200 OK|<h1>Tracker is connected</h1>"]);
        let client = ApiClient::new(base);
        let relay = OAuthRelay::open().expect("listen");
        let port = relay.port();
        assert!(relay.redirect_uri().starts_with("http://localhost:"));
        let waiting = std::thread::spawn(move || relay.serve(&client, Duration::from_secs(10)));

        let browser = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(10))
            .build();
        let missing = browser
            .get(&format!("http://127.0.0.1:{port}/favicon.ico"))
            .call();
        assert!(matches!(missing, Err(ureq::Error::Status(404, _))));
        let page = browser
            .get(&format!(
                "http://localhost:{port}/mcp-oauth/callback?code=abc&state=xyz"
            ))
            .call()
            .expect("callback")
            .into_string()
            .expect("page");
        assert_eq!(page, "<h1>Tracker is connected</h1>");
        assert!(
            waiting.join().expect("relay"),
            "the relay stops after the callback"
        );
        let forwarded = requests.recv().expect("forwarded");
        assert!(
            forwarded.starts_with("GET /api/mcp-oauth/callback?code=abc&state=xyz "),
            "{forwarded}"
        );
    }

    #[test]
    fn a_newer_sign_in_takes_over_the_listener() {
        let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let older = OAuthRelay::open().expect("listen");
        let newer = OAuthRelay::open().expect("listen again");
        let client = ApiClient::new("http://127.0.0.1:9");
        assert!(
            !older.serve(&client, Duration::from_secs(5)),
            "the older one stops at once"
        );
        drop(newer);
    }
}
