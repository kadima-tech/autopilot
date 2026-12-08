//! The private store for bug report screenshots (`bug-report-store.ts`).
//!
//! Issues on the Autopilot repository are public, so a screenshot must not
//! live in it (it used to be committed to a branch there). The bug reporter
//! submits it to the store, an endpoint in autopilot-web backed by a private
//! bucket. Submitting is open; reading needs the store's read key, which
//! maintainers and their workers hold through the project vault. The issue
//! links the stored copy, and work started from the issue downloads it with
//! that key (`image_request`).
//!
//! The wire contract is in docs/bug-report-store.md:
//!   POST {base}/v1/bug-reports/screenshots   {repository, title, reportedAt, image}  → 201 {id, url}
//!   GET  {base}/v1/bug-reports/screenshots/{id}   Authorization: Bearer <read key>  → the image

use autopilot_contracts::js;
use serde_json::{json, Value};

use super::api::{Http, Request};
use crate::domain::ticket_images::ImageRequest;

pub const STORE_PATH: &str = "/v1/bug-reports/screenshots";

/// Where screenshots are kept: the base URL (`AUTOPILOT_BUG_REPORT_STORE_URL`,
/// without a trailing slash) and the read key (`AUTOPILOT_BUG_REPORT_READ_KEY`),
/// which only reading needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BugReportStore {
    pub url: Option<String>,
    pub read_key: Option<String>,
}

/// `bugReportStoreFromEnv`: an `http:` URL is accepted only for a loopback host.
pub fn store_from_env(url: Option<&str>, read_key: Option<&str>) -> BugReportStore {
    let raw = js::trim(url.unwrap_or_default()).trim_end_matches('/').to_string();
    let read_key = Some(js::trim(read_key.unwrap_or_default()).to_string()).filter(|key| !key.is_empty());
    BugReportStore { url: (!raw.is_empty() && store_origin(&raw).is_some()).then_some(raw), read_key }
}

impl BugReportStore {
    pub fn from_process() -> BugReportStore {
        store_from_env(std::env::var("AUTOPILOT_BUG_REPORT_STORE_URL").ok().as_deref(), std::env::var("AUTOPILOT_BUG_REPORT_READ_KEY").ok().as_deref())
    }
}

fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => host == "localhost",
        Some(url::Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    }
}

/// The origin of an acceptable store URL, else `None`.
fn store_origin(raw: &str) -> Option<url::Origin> {
    let url = url::Url::parse(raw).ok()?;
    (url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url))).then(|| url.origin())
}

/// A URL the store answered with is used only when it is a screenshot under the store's own base URL.
fn is_store_screenshot_url(raw: &str, base: &str) -> bool {
    let (Some(origin), Ok(base), Ok(url)) = (store_origin(base), url::Url::parse(base), url::Url::parse(raw)) else { return false };
    let prefix = format!("{}{STORE_PATH}/", base.path().trim_end_matches('/'));
    url.origin() == origin && url.path().starts_with(&prefix) && url.path().len() > prefix.len()
}

/// `submitBugReportScreenshot`: the stored copy's id and the URL that reads it
/// back with the read key; the error says why it was not stored.
pub async fn submit(http: &dyn Http, store: &BugReportStore, repository: &str, title: &Value, reported_at: &str, image: &str) -> Result<(String, String), String> {
    let Some(base) = store.url.as_deref() else {
        return Err("no private screenshot store is configured (AUTOPILOT_BUG_REPORT_STORE_URL)".into());
    };
    let request = Request::new("POST", format!("{base}{STORE_PATH}")).header("accept", "application/json").json(&json!({ "repository": repository, "title": title, "reportedAt": reported_at, "image": image }));
    let reply = http.send(request).await.map_err(|err| format!("the screenshot store could not be reached: {err}"))?;
    if !reply.ok() {
        let detail = js::to_string(reply.json().get("error")).map(|detail| js::slice(&detail, 0, 300)).unwrap_or_default();
        return Err(format!("the screenshot store answered HTTP {}{}", reply.status, if detail.is_empty() { String::new() } else { format!(": {detail}") }));
    }
    let answer = reply.json();
    let field = |name: &str| answer.get(name).and_then(Value::as_str).map(|value| js::trim(value).to_string()).unwrap_or_default();
    let (id, url) = (field("id"), field("url"));
    if id.is_empty() || !is_store_screenshot_url(&url, base) {
        return Err("the screenshot store answered without a screenshot id and URL under its own address".into());
    }
    Ok((id, url))
}

/// `bugReportStoreImageRequest`: how to download a screenshot an issue links
/// from the store, with the read key, which is sent nowhere else. `None` for
/// any other URL, or without a key.
pub fn image_request(raw: &str, store: &BugReportStore) -> Option<ImageRequest> {
    let (base, key) = (store.url.as_deref()?, store.read_key.as_deref()?);
    is_store_screenshot_url(raw, base).then(|| ImageRequest { url: raw.to_string(), headers: vec![("authorization".into(), format!("Bearer {key}")), ("accept".into(), "image/*".into())] })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://autopilot.example/store";

    fn store(read_key: Option<&str>) -> BugReportStore {
        BugReportStore { url: Some(BASE.into()), read_key: read_key.map(str::to_string) }
    }

    #[test]
    fn the_store_comes_from_the_environment_trimmed() {
        assert_eq!(store_from_env(None, None), BugReportStore::default());
        assert_eq!(store_from_env(Some(" https://autopilot.example/store/ "), Some(" k ")), store(Some("k")));
    }

    #[test]
    fn a_store_url_that_is_not_https_other_than_loopback_is_ignored() {
        assert_eq!(store_from_env(Some("http://autopilot.example"), None).url, None);
        assert_eq!(store_from_env(Some("not a url"), None).url, None);
        assert_eq!(store_from_env(Some("http://127.0.0.1:8787"), None).url.as_deref(), Some("http://127.0.0.1:8787"));
        assert_eq!(store_from_env(Some("http://localhost:8787"), None).url.as_deref(), Some("http://localhost:8787"));
    }

    #[test]
    fn a_stored_screenshot_is_downloaded_with_the_read_key_which_no_other_host_receives() {
        let stored = format!("{BASE}{STORE_PATH}/shot_1");
        let request = image_request(&stored, &store(Some("read-key"))).unwrap();
        assert_eq!(request.url, stored);
        assert_eq!(request.headers, vec![("authorization".to_string(), "Bearer read-key".to_string()), ("accept".to_string(), "image/*".to_string())]);
        assert!(image_request(&format!("https://elsewhere.example/store{STORE_PATH}/x"), &store(Some("read-key"))).is_none());
        assert!(image_request(&format!("{BASE}/v1/other/x"), &store(Some("read-key"))).is_none());
        assert!(image_request(&format!("{BASE}{STORE_PATH}/"), &store(Some("read-key"))).is_none(), "an id is needed");
        assert!(image_request(&stored, &store(None)).is_none(), "without a key nothing is fetched");
    }
}
