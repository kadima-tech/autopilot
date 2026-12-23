use axum::body::{Body, HttpBody as _};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::StreamExt as _;
use tokio::io::AsyncWriteExt as _;

use super::agent_tools::bearer;
use crate::http::{error, ApiResult};
use crate::state::AppState;

const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn place(state: &AppState, id: &str, headers: &HeaderMap) -> Option<std::path::PathBuf> {
    state.hub.device_files().path(&state.config.data_dir, id, &bearer(headers).unwrap_or_default())
}

fn unauthorized() -> Response {
    error(StatusCode::UNAUTHORIZED, "This token does not give access to that file.")
}

async fn put_file(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> ApiResult {
    let Some(path) = place(&state, &id, &headers) else { return Ok(unauthorized()) };
    let too_large = || Ok(error(StatusCode::PAYLOAD_TOO_LARGE, "The file is larger than 2 GiB."));
    if body.size_hint().lower() > MAX_BYTES {
        return too_large();
    }
    if let Some(folder) = path.parent() {
        tokio::fs::create_dir_all(folder).await.map_err(anyhow::Error::from)?;
    }
    let mut file = tokio::fs::File::create(&path).await.map_err(anyhow::Error::from)?;
    let (mut chunks, mut size) = (body.into_data_stream(), 0);
    while let Some(chunk) = chunks.next().await {
        let Ok(chunk) = chunk else {
            let _ = tokio::fs::remove_file(&path).await;
            return Ok(error(StatusCode::BAD_REQUEST, "The file was cut short."));
        };
        size += chunk.len() as u64;
        if size > MAX_BYTES {
            let _ = tokio::fs::remove_file(&path).await;
            return too_large();
        }
        file.write_all(&chunk).await.map_err(anyhow::Error::from)?;
    }
    file.flush().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_file(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap) -> ApiResult {
    let Some(path) = place(&state, &id, &headers) else { return Ok(unauthorized()) };
    let Ok(file) = tokio::fs::File::open(&path).await else { return Ok(error(StatusCode::NOT_FOUND, "The file is not there.")) };
    let chunks = futures_util::stream::unfold(file, |mut file| async {
        let mut chunk = vec![0; 256 * 1024];
        match tokio::io::AsyncReadExt::read(&mut file, &mut chunk).await {
            Ok(0) => None,
            Ok(size) => {
                chunk.truncate(size);
                Some((Ok::<_, std::io::Error>(chunk), file))
            }
            Err(err) => Some((Err(err), file)),
        }
    });
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], Body::from_stream(chunks)).into_response())
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/agent/tools/device-files/{id}", get(get_file).put(put_file))
}
