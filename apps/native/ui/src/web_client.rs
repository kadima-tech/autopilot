//! [`WebClient`]: the HTTP client GPUI loads `img(url)` with. GPUI ships a
//! client that fails every request, so without this a remote image never
//! shows. It only reads: a `GET` of an `http(s)` URL, redirects followed,
//! the body capped at [`MAX_BYTES`], on its own thread so the executor is
//! never blocked.

use gpui_http_client::{
    anyhow, http::HeaderValue, AsyncBody, HttpClient, Method, Request, Response, Result, Url,
};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

/// The most a response body may hold (an image or a poster).
pub const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub struct WebClient {
    agent: ureq::Agent,
}

impl WebClient {
    pub fn new() -> Arc<Self> {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirects(5)
            .user_agent(concat!("Autopilot/", env!("CARGO_PKG_VERSION")))
            .build();
        Arc::new(Self { agent })
    }
}

fn fetch(agent: &ureq::Agent, url: &str) -> Result<Response<AsyncBody>> {
    let response = match agent.get(url).call() {
        Ok(response) => response,
        // A status the server answered is a response, for the caller to judge.
        Err(ureq::Error::Status(_, response)) => response,
        Err(error) => return Err(anyhow!("{error}")),
    };
    // ureq refuses a redirect to another scheme, so the final URL is web too.
    let status = response.status();
    let mut body = Vec::new();
    response
        .into_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut body)?;
    if body.len() as u64 > MAX_BYTES {
        return Err(anyhow!(
            "{url} is larger than {} MB",
            MAX_BYTES / 1024 / 1024
        ));
    }
    Ok(Response::builder()
        .status(status)
        .body(AsyncBody::from(body))?)
}

/// Whether `uri` may be fetched: an absolute `http(s)` URL with a host.
pub fn fetchable(uri: &str) -> bool {
    Url::parse(uri).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

impl HttpClient for WebClient {
    fn type_name(&self) -> &'static str {
        "autopilot-web-client"
    }

    fn user_agent(&self) -> Option<&HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        request: Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, Result<Response<AsyncBody>>> {
        let uri = request.uri().to_string();
        if request.method() != Method::GET || !fetchable(&uri) {
            let method = request.method().clone();
            return Box::pin(async move {
                Err(anyhow!(
                    "only GET of an http(s) URL is allowed, not {method} {uri}"
                ))
            });
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        let agent = self.agent.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch(&agent, &uri));
        });
        Box::pin(async move { rx.await.map_err(|_| anyhow!("the request was dropped"))? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_urls_are_fetched() {
        assert!(fetchable("https://example.com/a.png"));
        assert!(fetchable("http://127.0.0.1:8080/x"));
        for bad in [
            "file:///etc/passwd",
            "data:image/png;base64,AA",
            "ftp://x/y",
            "https:",
            "/relative.png",
        ] {
            assert!(!fetchable(bad), "{bad}");
        }
    }

    /// A local server stands in for the web: the body arrives through
    /// GPUI's client interface, and a refused scheme never leaves.
    #[test]
    fn a_get_returns_the_body() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((stream, _)) = server.accept() {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let _ = reader.get_mut().write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nPNGDATA",
                );
            }
        });
        let client = WebClient::new();
        let mut response = futures::executor::block_on(client.get(
            &format!("http://127.0.0.1:{port}/a.png"),
            ().into(),
            true,
        ))
        .unwrap();
        assert!(response.status().is_success());
        let mut body = Vec::new();
        futures::executor::block_on(futures::AsyncReadExt::read_to_end(
            response.body_mut(),
            &mut body,
        ))
        .unwrap();
        assert_eq!(body, b"PNGDATA");
        assert!(
            futures::executor::block_on(client.get("file:///etc/passwd", ().into(), true)).is_err()
        );
    }
}
