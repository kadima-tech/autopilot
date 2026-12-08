//! Outbound HTTP, through `wasi:http`. Only the hosts the plugin's manifest
//! lists in `server.network` answer; any other is refused before a
//! connection is made.

use serde::de::DeserializeOwned;
use serde::Serialize;
use wasip2::http::outgoing_handler;
use wasip2::http::types::{Fields, IncomingBody, Method, OutgoingBody, OutgoingRequest, Scheme};
use wasip2::io::streams::StreamError;

use crate::Result;

/// The most of a response body read.
const BODY_MAX: usize = 16 << 20;

/// A request to send.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn new(method: &str, url: &str) -> Request {
        Request { method: method.to_ascii_uppercase(), url: url.into(), headers: Vec::new(), body: Vec::new() }
    }

    pub fn get(url: &str) -> Request {
        Request::new("GET", url)
    }

    pub fn post(url: &str) -> Request {
        Request::new("POST", url)
    }

    pub fn header(mut self, name: &str, value: &str) -> Request {
        self.headers.push((name.to_ascii_lowercase(), value.into()));
        self
    }

    /// A JSON body, with its content type.
    pub fn json<T: Serialize + ?Sized>(self, body: &T) -> Result<Request> {
        let body = serde_json::to_vec(body).map_err(|err| err.to_string())?;
        Ok(Request { body, ..self.header("content-type", "application/json") })
    }

    pub fn send(self) -> Result<Response> {
        send(self)
    }
}

/// What the server answered.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|err| format!("The response is not the JSON expected: {err}"))
    }
}

/// `https://host:port/path?query` as its parts.
fn split(url: &str) -> Result<(Scheme, &str, &str)> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("\"{url}\" is not an absolute URL"))?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "https" => Scheme::Https,
        "http" => Scheme::Http,
        other => return Err(format!("Only http and https URLs can be fetched, not {other}")),
    };
    let (authority, path) = rest.find(['/', '?']).map_or((rest, "/"), |at| (&rest[..at], &rest[at..]));
    if authority.is_empty() {
        return Err(format!("\"{url}\" names no host"));
    }
    Ok((scheme, authority, path))
}

fn method_of(method: &str) -> Method {
    match method {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "PATCH" => Method::Patch,
        "OPTIONS" => Method::Options,
        other => Method::Other(other.into()),
    }
}

/// Send `request` and read the whole response.
pub fn send(request: Request) -> Result<Response> {
    let (scheme, authority, path) = split(&request.url)?;
    let path = if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
    let headers: Vec<(String, Vec<u8>)> = request.headers.iter().map(|(name, value)| (name.clone(), value.as_bytes().to_vec())).collect();
    let fields = Fields::from_list(&headers).map_err(|err| format!("A header was refused: {err:?}"))?;
    let outgoing = OutgoingRequest::new(fields);
    let fail = |what: &str| format!("The request's {what} was refused");
    outgoing.set_method(&method_of(&request.method)).map_err(|()| fail("method"))?;
    outgoing.set_scheme(Some(&scheme)).map_err(|()| fail("scheme"))?;
    outgoing.set_authority(Some(authority)).map_err(|()| fail("host"))?;
    outgoing.set_path_with_query(Some(&path)).map_err(|()| fail("path"))?;
    let body = outgoing.body().map_err(|()| fail("body"))?;
    let pending = outgoing_handler::handle(outgoing, None).map_err(|err| format!("{err}"))?;
    {
        let stream = body.write().map_err(|()| fail("body"))?;
        for chunk in request.body.chunks(4096) {
            stream.blocking_write_and_flush(chunk).map_err(|err| format!("Sending the body failed: {err:?}"))?;
        }
    }
    OutgoingBody::finish(body, None).map_err(|err| format!("{err}"))?;

    let response = loop {
        if let Some(answer) = pending.get() {
            break answer.map_err(|()| "The response was already read".to_string())?.map_err(|err| format!("{err}"))?;
        }
        pending.subscribe().block();
    };
    let status = response.status();
    let headers = response.headers().entries().into_iter().map(|(name, value)| (name, String::from_utf8_lossy(&value).into_owned())).collect();
    let incoming = response.consume().map_err(|()| "The response body was already read".to_string())?;
    let mut bytes = Vec::new();
    {
        let stream = incoming.stream().map_err(|()| "The response body was already read".to_string())?;
        loop {
            match stream.blocking_read(64 << 10) {
                Ok(chunk) => {
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() > BODY_MAX {
                        return Err(format!("The response is larger than {} MiB", BODY_MAX >> 20));
                    }
                }
                Err(StreamError::Closed) => break,
                Err(StreamError::LastOperationFailed(err)) => return Err(format!("Reading the response failed: {}", err.to_debug_string())),
            }
        }
    }
    drop(IncomingBody::finish(incoming));
    Ok(Response { status, headers, body: bytes })
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn a_url_splits_into_what_wasi_http_is_given() {
        let (_, authority, path) = split("https://api.linear.app/graphql?x=1").unwrap();
        assert_eq!((authority, path), ("api.linear.app", "/graphql?x=1"));
        let (_, authority, path) = split("http://localhost:8080").unwrap();
        assert_eq!((authority, path), ("localhost:8080", "/"));
        assert!(split("ftp://x/y").is_err());
        assert!(split("/relative").is_err());
        assert!(split("https:///nohost").is_err());
    }
}
