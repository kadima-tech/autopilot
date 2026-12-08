//! The native app's dev builds (`app-releases.ts`): every main commit's macOS
//! bundle, published by `.github/workflows/native-dev.yml` as a `dev-<build>`
//! prerelease of the Autopilot repository. The repository is private, so the
//! app asks the control plane, which reads releases and streams the bundle
//! with the GitHub credential it already holds.

use autopilot_contracts::js;
use serde_json::{json, Value};

use super::account::{parse_config, Env, GithubConfig};
use super::api::{api_request, redact_secrets, GithubError, Http, Request, API_VERSION};
use super::AUTOPILOT_REPOSITORY;

pub const DEV_TAG_PREFIX: &str = "dev-";
/// The release notes carry the build's facts as JSON after this marker,
/// written by `scripts/native-release.mjs`, the other end of this format.
pub const DEV_BUILD_MARKER: &str = "<!-- autopilot:dev-build ";

/// `appReleaseOptionsFromEnv`: `AUTOPILOT_APP_RELEASE_REPO`, else Autopilot's own repository.
pub fn repository_from_env(configured: Option<&str>) -> String {
    configured.map(js::trim).filter(|repository| !repository.is_empty()).unwrap_or(AUTOPILOT_REPOSITORY).to_string()
}

pub fn repository() -> String {
    repository_from_env(std::env::var("AUTOPILOT_APP_RELEASE_REPO").ok().as_deref())
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn integer(value: Option<&Value>) -> Option<i64> {
    let number = js::to_number(value);
    (number.is_finite() && number.fract() == 0.0).then_some(number as i64)
}

/// `parseDevBuild`: a release's dev build, or none when it is not one this app can install.
pub fn parse_dev_build(release: &Value) -> Option<Value> {
    let tag = js::to_string(release.get("tag_name")).unwrap_or_default();
    if !js::truthy(release.get("prerelease")) || js::truthy(release.get("draft")) || !tag.starts_with(DEV_TAG_PREFIX) {
        return None;
    }
    let body = js::to_string(release.get("body")).unwrap_or_default();
    let start = body.find(DEV_BUILD_MARKER)?;
    let end = start + body[start..].find("-->")?;
    let facts: Value = serde_json::from_str(&body[start + DEV_BUILD_MARKER.len()..end]).ok()?;
    let build = integer(facts.get("build")).filter(|build| *build > 0)?;
    let sha256 = js::to_string(facts.get("sha256")).unwrap_or_default().to_lowercase();
    let asset_name = js::to_string(facts.get("asset")).unwrap_or_default();
    if !is_sha256(&sha256) || asset_name.is_empty() {
        return None;
    }
    let asset = release.get("assets").and_then(Value::as_array)?.iter().find(|candidate| candidate.get("name").and_then(Value::as_str) == Some(&asset_name))?;
    let asset_id = asset.get("id").filter(|id| id.as_f64().is_some_and(|id| id.fract() == 0.0))?;
    let published_at = [release.get("published_at"), release.get("created_at")].into_iter().flatten().find(|at| !at.is_null()).and_then(|at| js::to_string(Some(at))).unwrap_or_default();
    Some(json!({
        "tag": tag,
        "version": js::to_string(facts.get("version")).unwrap_or_default(),
        "build": build,
        "commit": js::to_string(facts.get("commit")).unwrap_or_default(),
        "publishedAt": published_at,
        "url": js::to_string(release.get("html_url")).unwrap_or_default(),
        "sha256": sha256,
        "asset": { "id": asset_id, "name": asset_name, "size": js::number_value(js::to_number(Some(asset.get("size").unwrap_or(&json!(0))))) },
    }))
}

/// `newestDevBuild`: the highest-numbered dev build among `releases`.
pub fn newest_dev_build(releases: &[Value]) -> Option<Value> {
    let mut newest: Option<Value> = None;
    for build in releases.iter().filter_map(parse_dev_build) {
        if newest.as_ref().is_none_or(|current| build["build"].as_i64() > current["build"].as_i64()) {
            newest = Some(build);
        }
    }
    newest
}

pub const NO_CREDENTIAL: &str = "The control plane has no GitHub credential to read Autopilot's dev builds. Set GITHUB_TOKEN (or GH_TOKEN) for the API process, or run `gh auth login`.";

/// The repository's connection with the install's token, or why there is none.
pub fn config(token: Option<String>, repository: &str) -> Result<GithubConfig, GithubError> {
    let Some(token) = token.filter(|token| !token.is_empty()) else { return Err(GithubError::new(NO_CREDENTIAL)) };
    parse_config(&json!({ "repository": repository, "token": token }), &Env::default()).map_err(GithubError::new)
}

/// `latestDevBuild`: `{ release }`, the newest dev build or null. Runs on workers never stop for an app update.
pub async fn latest_dev_build(http: &dyn Http, config: &GithubConfig) -> Result<Value, GithubError> {
    // Newest first; a page of 30 always reaches past the dev builds the workflow keeps.
    let releases = api_request(http, &config.credential(), &format!("/repos/{}/{}/releases?per_page=30", config.owner, config.repo), "GET", None).await?;
    let listed = releases.as_array().cloned().unwrap_or_default();
    Ok(json!({ "release": newest_dev_build(&listed) }))
}

/// The download of one asset's bytes (GitHub redirects it to storage).
pub fn asset_request(config: &GithubConfig, id: &str) -> Request {
    let base = config.api_base_url.trim_end_matches('/');
    Request::new("GET", format!("{base}/repos/{}/{}/releases/assets/{id}", config.owner, config.repo))
        .header("accept", "application/octet-stream")
        .header("x-github-api-version", API_VERSION)
        .bearer(&config.token)
}

/// A failed read as the route reports it.
pub fn failure(err: &GithubError, repository: &str) -> String {
    if err.auth {
        format!("GitHub rejected the control plane's credential for {repository}. Check that GITHUB_TOKEN (or `gh auth`) can read its releases.")
    } else {
        redact_secrets(&err.message)
    }
}

/// A download GitHub refused, as the route reports it.
pub fn download_failure(status: u16, body: &str) -> String {
    let detail = redact_secrets(&js::slice(body, 0, 300));
    let detail = if detail.is_empty() { String::new() } else { format!(": {detail}") };
    format!("GitHub answered {status} for the build download{detail}")
}
