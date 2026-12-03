//! Smart-HTTP access to the control plane's bare mirrors for `git` transport
//! workers, through `git http-backend`: a port of `apps/api/src/domain/git-http.ts`
//! for workstream lease tokens, which are `leases` rows, and a Verify step's
//! checkout lease tokens (`checkout_leases`, read-only; `domain/checkout_provisioning.rs`).
//! Any other token is answered by the TypeScript API (`routes/git.rs`).
//!
//! Fetches see only the lease's refs, pushes may write only its push ref (the
//! pre-receive hook, `GIT_PRE_RECEIVE_HOOK`), and the token stops working when
//! the lease ends, expires or is re-granted. A push has no side effect here:
//! the completion reads the pushed ref.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use autopilot_contracts::git_access::{git_config_env, git_pre_receive_hook, GitConfigEntry};
use autopilot_contracts::js::parse_int;
use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use futures_util::StreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, OnceCell};

/// What one lease token may do on one repository's mirror.
pub struct GitGrant {
    pub run_id: String,
    /// The workstream branch; advertised to pushes so they send only new objects.
    pub branch_ref: String,
    pub read_refs: Vec<String>,
    /// The only ref a push may create or move.
    pub push_ref: String,
    /// A checkout lease: it may only fetch.
    pub read_only: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum GitService {
    UploadPack,
    ReceivePack,
}

impl GitService {
    fn parse(name: &str) -> Option<GitService> {
        match name {
            "git-upload-pack" => Some(GitService::UploadPack),
            "git-receive-pack" => Some(GitService::ReceivePack),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            GitService::UploadPack => "git-upload-pack",
            GitService::ReceivePack => "git-receive-pack",
        }
    }
}

/// Compare two tokens in constant time.
pub fn same_token(left: &str, right: &str) -> bool {
    let a = Sha256::digest(left.as_bytes());
    let b = Sha256::digest(right.as_bytes());
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Where `git http-backend` lives, or `None` when this git has none.
pub async fn find_http_backend() -> Option<PathBuf> {
    static BACKEND: OnceCell<Option<PathBuf>> = OnceCell::const_new();
    BACKEND
        .get_or_init(|| async {
            let output = tokio::process::Command::new("git").arg("--exec-path").output().await.ok()?;
            if !output.status.success() {
                return None;
            }
            let backend = Path::new(String::from_utf8_lossy(&output.stdout).trim()).join("git-http-backend");
            backend.exists().then_some(backend)
        })
        .await
        .clone()
}

/// `DATA_DIR/git-hooks` with the pre-receive hook in it, written once (the TypeScript API writes the same file).
pub async fn hooks_dir(data_dir: &Path) -> Result<PathBuf, String> {
    static HOOKS: OnceCell<Result<PathBuf, String>> = OnceCell::const_new();
    HOOKS
        .get_or_init(|| async {
            let dir = data_dir.join("git-hooks");
            let hook = dir.join("pre-receive");
            let install = async {
                tokio::fs::create_dir_all(&dir).await?;
                if tokio::fs::read_to_string(&hook).await.ok().as_deref() != Some(git_pre_receive_hook()) {
                    tokio::fs::write(&hook, git_pre_receive_hook()).await?;
                }
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).await
            };
            install.await.map(|()| dir).map_err(|err| err.to_string())
        })
        .await
        .clone()
}

/// The bearer token, or a Basic password (what git credential helpers send).
pub fn presented_token(headers: &HeaderMap) -> Option<String> {
    let header = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()).unwrap_or("");
    let token = if let Some(bearer) = header.strip_prefix("Bearer ") {
        bearer.trim().to_string()
    } else {
        let basic = header.strip_prefix("Basic ")?;
        let decoded = base64::engine::general_purpose::STANDARD.decode(basic.trim()).unwrap_or_default();
        let decoded = String::from_utf8_lossy(&decoded).into_owned();
        match decoded.find(':') {
            Some(colon) => decoded[colon + 1..].to_string(),
            None => decoded,
        }
    };
    (!token.is_empty()).then_some(token)
}

/// The repository id of `<repoId>.git`, when it is a plain name.
pub fn repo_id_of(repo: &str) -> Option<&str> {
    let id = repo.strip_suffix(".git")?;
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    (plain && !id.starts_with('.')).then_some(id)
}

/// The smart protocol's service for a request, or `None` for any other path (the dumb protocol is never served).
pub fn service_for(method: &str, rest: &str, query: &str) -> Option<GitService> {
    if method == "GET" && rest == "info/refs" {
        let service = url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "service").map(|(_, value)| value);
        return service.as_deref().and_then(GitService::parse);
    }
    if method == "POST" {
        return GitService::parse(rest);
    }
    None
}

fn js_text(git: &Value, key: &str) -> String {
    match git.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".into(),
        None => "undefined".into(),
        Some(other) => other.to_string(),
    }
}

/// `WorkstreamTurnSource.authorizeGit`: the grant of a held, unexpired
/// workstream lease's token on its own repository, or `None`.
pub async fn authorize_workstream(db: &PgPool, token: &str, repo_id: &str) -> sqlx::Result<Option<GitGrant>> {
    let row = sqlx::query(
        "select l.run_id, l.git, l.expires_at > now() as live from leases l
          where l.status = 'active' and l.git->>'token' = $1 order by l.created_at desc limit 1",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let git: Option<Value> = row.try_get("git")?;
    let Some(git) = git.filter(Value::is_object) else { return Ok(None) };
    let live: Option<bool> = row.try_get("live")?;
    let token_matches = git.get("token").and_then(Value::as_str).is_some_and(|stored| same_token(stored, token));
    if !token_matches || git.get("repoId").and_then(Value::as_str) != Some(repo_id) || live != Some(true) {
        return Ok(None);
    }
    let branch_ref = format!("refs/heads/{}", js_text(&git, "branch"));
    let push_ref = js_text(&git, "pushRef");
    let mut read_refs = vec![branch_ref.clone()];
    if let Some(base) = git.get("baseRef").and_then(Value::as_str).filter(|base| !base.is_empty()) {
        read_refs.push(base.to_string());
    }
    read_refs.push(push_ref.clone());
    Ok(Some(GitGrant { run_id: row.try_get("run_id")?, branch_ref, read_refs, push_ref, read_only: false }))
}

fn backend_config(service: GitService, grant: &GitGrant, hooks_dir: &Path) -> Vec<GitConfigEntry> {
    let entry = |key: &str, value: &str| (key.to_string(), value.to_string());
    let mut config = vec![
        entry("http.getanyfile", "false"),
        entry("http.uploadpack", "true"),
        entry("http.receivepack", if service == GitService::ReceivePack { "true" } else { "false" }),
        entry("core.hooksPath", &hooks_dir.to_string_lossy()),
        entry("uploadpack.hideRefs", "refs/"),
        entry("receive.hideRefs", "refs/"),
        entry("receive.advertisePushOptions", "false"),
    ];
    for reference in &grant.read_refs {
        config.push(entry("uploadpack.hideRefs", &format!("!{reference}")));
    }
    config.push(entry("receive.hideRefs", &format!("!{}", grant.branch_ref)));
    if grant.push_ref != grant.branch_ref {
        config.push(entry("receive.hideRefs", &format!("!{}", grant.push_ref)));
    }
    config
}

pub fn text(status: StatusCode, message: &str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain")], message.to_string()).into_response()
}

/// One served request.
pub struct GitRequest<'a> {
    pub repos_dir: &'a Path,
    pub hooks_dir: &'a Path,
    pub backend: &'a Path,
    pub repo_id: &'a str,
    pub rest: &'a str,
    pub query: &'a str,
    pub method: &'a str,
    pub headers: &'a HeaderMap,
    pub service: GitService,
    pub grant: &'a GitGrant,
}

/// The CGI head `git http-backend` wrote: where it ends and the separator's length.
fn head_end(head: &[u8]) -> Option<(usize, usize)> {
    let find = |needle: &[u8]| head.windows(needle.len()).position(|window| window == needle);
    match (find(b"\r\n\r\n"), find(b"\n\n")) {
        (Some(crlf), lf) if lf.is_none_or(|lf| crlf < lf) => Some((crlf, 4)),
        (_, Some(lf)) => Some((lf, 2)),
        _ => None,
    }
}

fn parse_head(head: &[u8]) -> (StatusCode, HeaderMap) {
    let mut status = StatusCode::OK;
    let mut headers = HeaderMap::new();
    for line in String::from_utf8_lossy(head).split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(colon) = line.find(':').filter(|colon| *colon > 0) else { continue };
        let name = line[..colon].trim();
        let value = line[colon + 1..].trim();
        if name.eq_ignore_ascii_case("status") {
            let code = parse_int(value);
            status = (code.is_finite() && code != 0.0).then(|| StatusCode::from_u16(code as u16).ok()).flatten().unwrap_or(StatusCode::OK);
        } else if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) {
            headers.insert(name, value);
        }
    }
    (status, headers)
}

fn keep_tail(text: &mut String, max: usize) {
    let count = text.chars().count();
    if count > max {
        *text = text.chars().skip(count - max).collect();
    }
}

/// Run `git http-backend` for one request: the request body streams into it
/// and its output streams back, never buffered whole.
pub async fn serve(request: GitRequest<'_>, body: Body) -> Response {
    let header_text = |name: header::HeaderName| request.headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
    let config = backend_config(request.service, request.grant, request.hooks_dir);
    let mut command = tokio::process::Command::new(request.backend);
    command.env_clear();
    for name in ["PATH", "HOME"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("GIT_PROJECT_ROOT", request.repos_dir)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", format!("/{}.git/{}", request.repo_id, request.rest))
        .env("REQUEST_METHOD", request.method)
        .env("QUERY_STRING", request.query)
        .env("CONTENT_TYPE", header_text(header::CONTENT_TYPE).unwrap_or_default())
        .env("REMOTE_USER", &request.grant.run_id)
        .env("REMOTE_ADDR", "")
        .env("AUTOPILOT_PUSH_REF", &request.grant.push_ref)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(git_config_env(&config, []));
    if let Some(length) = header_text(header::CONTENT_LENGTH).filter(|length| !length.is_empty()) {
        command.env("CONTENT_LENGTH", length);
    }
    if let Some(encoding) = header_text(header::CONTENT_ENCODING).filter(|encoding| !encoding.is_empty()) {
        command.env("HTTP_CONTENT_ENCODING", encoding);
    }
    // Git-Protocol is deliberately not forwarded: protocol v0 keeps hidden refs unfetchable by object id.
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return text(StatusCode::INTERNAL_SERVER_ERROR, &format!("git http-backend failed: {err}\n")),
    };
    let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return text(StatusCode::INTERNAL_SERVER_ERROR, "git http-backend failed: no pipes\n");
    };

    let (aborted_tx, mut aborted) = mpsc::channel::<()>(1);
    tokio::spawn(async move {
        let mut body = body.into_data_stream();
        while let Some(chunk) = body.next().await {
            match chunk {
                Ok(chunk) => {
                    if stdin.write_all(&chunk).await.is_err() {
                        return;
                    }
                }
                Err(_) => {
                    let _ = aborted_tx.try_send(());
                    return;
                }
            }
        }
    });
    let stderr_task = tokio::spawn(async move {
        let mut collected = String::new();
        let mut buffer = vec![0u8; 8192];
        while let Ok(read) = stderr.read(&mut buffer).await {
            if read == 0 {
                break;
            }
            collected.push_str(&String::from_utf8_lossy(&buffer[..read]));
            keep_tail(&mut collected, 4000);
        }
        collected
    });

    let (head_tx, head_rx) = oneshot::channel::<Result<(StatusCode, HeaderMap, Bytes), Response>>();
    let (body_tx, mut body_rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    let service = request.service.name();
    let run_id = request.grant.run_id.clone();
    tokio::spawn(async move {
        let mut head = Vec::new();
        let mut head_tx = Some(head_tx);
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let read = tokio::select! {
                read = stdout.read(&mut buffer) => read.unwrap_or(0),
                Some(()) = aborted.recv() => {
                    let _ = child.start_kill();
                    0
                }
            };
            if read == 0 {
                break;
            }
            let chunk = &buffer[..read];
            match head_tx.take() {
                None => {
                    if body_tx.send(Ok(Bytes::copy_from_slice(chunk))).await.is_err() {
                        let _ = child.start_kill();
                        break;
                    }
                }
                Some(sender) => {
                    head.extend_from_slice(chunk);
                    match head_end(&head) {
                        None => head_tx = Some(sender),
                        Some((end, separator)) => {
                            let (status, headers) = parse_head(&head[..end]);
                            let rest = Bytes::copy_from_slice(&head[end + separator..]);
                            if sender.send(Ok((status, headers, rest))).is_err() {
                                let _ = child.start_kill();
                                break;
                            }
                        }
                    }
                }
            }
        }
        let code = child.wait().await.ok().and_then(|status| status.code());
        let stderr = stderr_task.await.unwrap_or_default();
        let code_text = code.map_or_else(|| "null".to_string(), |code| code.to_string());
        if let Some(sender) = head_tx {
            let message = format!("git http-backend exited with {code_text}: {}\n", stderr.trim());
            let _ = sender.send(Err(text(StatusCode::INTERNAL_SERVER_ERROR, &message)));
        }
        if code != Some(0) && !stderr.trim().is_empty() {
            eprintln!("[server] git {service} for {run_id}: {}", stderr.trim());
        }
    });

    match head_rx.await {
        Ok(Ok((status, headers, rest))) => {
            let first = futures_util::stream::iter((!rest.is_empty()).then_some(Ok::<_, std::io::Error>(rest)));
            let following = futures_util::stream::poll_fn(move |cx| body_rx.poll_recv(cx));
            let mut response = Response::new(Body::from_stream(first.chain(following)));
            *response.status_mut() = status;
            *response.headers_mut() = headers;
            response
        }
        Ok(Err(response)) => response,
        Err(_) => text(StatusCode::INTERNAL_SERVER_ERROR, "git http-backend failed: it stopped answering\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_smart_protocol_is_served() {
        assert!(service_for("GET", "info/refs", "service=git-upload-pack") == Some(GitService::UploadPack));
        assert!(service_for("GET", "info/refs", "service=git-receive-pack") == Some(GitService::ReceivePack));
        assert!(service_for("GET", "info/refs", "").is_none());
        assert!(service_for("GET", "HEAD", "").is_none());
        assert!(service_for("POST", "git-receive-pack", "") == Some(GitService::ReceivePack));
        assert!(service_for("GET", "git-upload-pack", "").is_none());
        assert!(service_for("HEAD", "info/refs", "service=git-upload-pack").is_none());
    }

    #[test]
    fn repository_names_are_plain() {
        assert_eq!(repo_id_of("repo_1.git"), Some("repo_1"));
        assert_eq!(repo_id_of(".hidden.git"), None);
        assert_eq!(repo_id_of("repo"), None);
        assert_eq!(repo_id_of("a b.git"), None);
    }

    #[test]
    fn a_basic_password_is_the_token() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Basic eDp0b2tlbg==".parse().unwrap());
        assert_eq!(presented_token(&headers).as_deref(), Some("token"));
        headers.insert(header::AUTHORIZATION, "Bearer  t ".parse().unwrap());
        assert_eq!(presented_token(&headers).as_deref(), Some("t"));
        headers.insert(header::AUTHORIZATION, "Basic eDo=".parse().unwrap());
        assert_eq!(presented_token(&headers), None);
    }

    #[test]
    fn the_cgi_head_ends_at_the_first_blank_line() {
        let (status, headers) = parse_head(b"Status: 403 Forbidden\r\nContent-Type: text/plain");
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(headers.get("content-type").unwrap(), "text/plain");
        assert_eq!(head_end(b"A: b\r\n\r\nbody\n\n"), Some((4, 4)));
        assert_eq!(head_end(b"A: b\n\nbody\r\n\r\n"), Some((4, 2)));
        assert_eq!(head_end(b"A: b\r\n"), None);
    }
}
