//! WebSockets on this server's own hyper connections: accepting a worker's
//! (`/api/worker`) and opening the worker hub's link to the TypeScript API.
//! The handshake is done here, as `proxy` does for forwarded upgrades, and
//! the frames by `tokio-tungstenite`.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use base64::Engine;
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use sha1::{Digest, Sha1};
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::WebSocketStream;

pub use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
pub use tokio_tungstenite::tungstenite::Message;

pub type Socket = WebSocketStream<TokioIo<Upgraded>>;

/// RFC 6455 §1.3.
const ACCEPT_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// The payload limit of the `ws` package the TypeScript hub used (100 MiB).
const MAX_PAYLOAD: usize = 100 * 1024 * 1024;

fn config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(MAX_PAYLOAD)).max_frame_size(Some(MAX_PAYLOAD))
}

fn accept_key(key: &str) -> String {
    let mut sha = Sha1::new();
    sha.update(key.as_bytes());
    sha.update(ACCEPT_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(sha.finalize())
}

/// Whether the request asks to switch to a WebSocket.
pub fn is_websocket(headers: &HeaderMap) -> bool {
    headers.get(header::UPGRADE).and_then(|value| value.to_str().ok()).is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
        && headers.contains_key(header::SEC_WEBSOCKET_KEY)
}

/// Answer the handshake; the socket is ready once the client has switched.
pub fn accept(mut request: Request) -> (Response, impl std::future::Future<Output = Option<Socket>>) {
    let key = request.headers().get(header::SEC_WEBSOCKET_KEY).and_then(|value| value.to_str().ok()).unwrap_or("").to_string();
    let upgrade = hyper::upgrade::on(&mut request);
    let response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header(header::SEC_WEBSOCKET_ACCEPT, accept_key(&key))
        .body(Body::empty())
        .expect("static response");
    let socket = async move {
        match upgrade.await {
            Ok(upgraded) => Some(WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config())).await),
            Err(err) => {
                eprintln!("[server] a WebSocket upgrade failed: {err}");
                None
            }
        }
    };
    (response, socket)
}

/// Open a WebSocket to `path` on `authority` (`host:port`), with extra request headers.
pub async fn connect(authority: &str, path: &str, headers: &[(&str, &str)]) -> anyhow::Result<Socket> {
    let stream = tokio::net::TcpStream::connect(authority).await?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        let _ = connection.with_upgrades().await;
    });
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce)?;
    let key = base64::engine::general_purpose::STANDARD.encode(nonce);
    let mut request = http::Request::get(path)
        .header(header::HOST, authority)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, &key);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = sender.send_request(request.body(Body::empty())?).await?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        anyhow::bail!("{path} answered {} instead of switching to a WebSocket", response.status());
    }
    let accepted = response.headers().get(header::SEC_WEBSOCKET_ACCEPT).and_then(|value| value.to_str().ok());
    if accepted != Some(accept_key(&key).as_str()) {
        anyhow::bail!("{path} answered the WebSocket handshake with the wrong key");
    }
    let upgraded = hyper::upgrade::on(&mut response).await?;
    Ok(WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Client, Some(config())).await)
}

/// A close frame with a code and reason.
pub fn close(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame { code: code.into(), reason: reason.into() }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_accept_key_is_the_rfc_example() {
        assert_eq!(super::accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }
}
