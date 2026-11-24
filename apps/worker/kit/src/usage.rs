//! Shared pieces for a harness's usage probe: parsing helpers, the empty
//! value and the provider fetch with the probe timeout. Nothing here knows
//! any harness.

use std::time::Duration;

use autopilot_contracts::harness::{HarnessAllowanceKind, HarnessUsage, HarnessUsageStatus, HarnessUsageWindow};
use serde_json::Value;

use crate::http::{fetch_json, FetchJsonResult};
use crate::json::{num, text};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);

pub fn array_of(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

pub fn bool_of(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true))) || value.and_then(Value::as_str) == Some("true")
}

/// A percentage clamped to 0–100 and rounded to one decimal.
pub fn percent(value: Option<&Value>) -> Option<f64> {
    let n = num(value)?;
    Some((n.clamp(0.0, 100.0) * 10.0).round() / 10.0)
}

/// RFC 3339 strings and unix seconds or milliseconds, as an ISO string.
pub fn iso(value: Option<&Value>) -> Option<String> {
    if let Some(numeric) = num(value) {
        let ms = if numeric > 1e12 { numeric } else { numeric * 1000.0 };
        return ms.is_finite().then(|| autopilot_contracts::js::iso_from_ms(ms));
    }
    let raw = text(value)?;
    autopilot_contracts::js::parse_date_ms(&raw).map(autopilot_contracts::js::iso_from_ms)
}

pub fn empty_usage(detail: &str, status: HarnessUsageStatus) -> HarnessUsage {
    HarnessUsage {
        status,
        allowance: HarnessAllowanceKind::Unknown,
        subscription: None,
        plan: None,
        windows: Vec::new(),
        stale: false,
        detail: Some(detail.to_owned()),
        fetched_at: None,
    }
}

pub fn unavailable(detail: &str) -> HarnessUsage {
    empty_usage(detail, HarnessUsageStatus::Unavailable)
}

pub fn allowance_of(windows: &[HarnessUsageWindow]) -> HarnessAllowanceKind {
    let metered: Vec<&HarnessUsageWindow> = windows.iter().filter(|window| window.used_percent.is_some()).collect();
    let short = metered.iter().any(|w| w.window_seconds.is_some_and(|s| s > 0.0 && s <= 6.0 * 3600.0));
    let weekly = metered.iter().any(|w| w.window_seconds.is_some_and(|s| s >= 6.0 * 86400.0));
    if short {
        HarnessAllowanceKind::Windowed
    } else if weekly {
        HarnessAllowanceKind::Weekly
    } else if !windows.is_empty() {
        HarnessAllowanceKind::Total
    } else {
        HarnessAllowanceKind::Unknown
    }
}

pub fn window_label(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds else { return "Usage window".into() };
    if seconds == 18000.0 {
        return "5-hour window".into();
    }
    if seconds == 604800.0 {
        return "Weekly".into();
    }
    if seconds == 3600.0 {
        return "Hourly".into();
    }
    if seconds % 86400.0 == 0.0 {
        return format!("{}-day window", autopilot_contracts::js::number(seconds / 86400.0));
    }
    format!("{}-hour window", (seconds / 3600.0).round())
}

/// A percentage window from a provider row, or `None` without a percentage.
pub fn percent_window(key: &str, label: &str, value: Option<&Value>, seconds: Option<f64>) -> Option<HarnessUsageWindow> {
    let row = value?.as_object()?;
    let get = |keys: &[&str]| keys.iter().find_map(|key| row.get(*key).filter(|v| !v.is_null()));
    let used = percent(get(&["utilization", "used_percent", "usedPercent"]))?;
    Some(HarnessUsageWindow {
        key: key.to_owned(),
        label: label.to_owned(),
        used_percent: Some(used),
        resets_at: iso(get(&["resets_at", "resetsAt", "reset_at"])),
        window_seconds: num(get(&["limit_window_seconds", "window_seconds", "windowSeconds"])).or(seconds),
        remaining: None,
        limit: None,
        unit: None,
        unlimited: None,
    })
}

/// A failed provider read as an empty allowance, stamped now.
///
/// A 429 is the provider pacing us, not broken data: it is `unavailable`
/// rather than `error`, and its `Retry-After` is noted for the usage cache
/// (`read_noting_rate_limit`) so the next read waits at least that long.
pub fn usage_failure(name: &str, result: &FetchJsonResult) -> HarnessUsage {
    let (detail, status) = match result.status {
        401 | 403 => (format!("{name} sign-in is no longer valid — sign in again to restore usage."), HarnessUsageStatus::Error),
        429 => {
            note_rate_limit(retry_after(result.retry_after.as_deref()));
            (format!("{name} is rate limiting usage reads, so Autopilot waits before asking again."), HarnessUsageStatus::Unavailable)
        }
        status => (
            format!("{name} usage is unavailable: {}.", result.error.clone().unwrap_or_else(|| format!("HTTP {status}"))),
            HarnessUsageStatus::Error,
        ),
    };
    let mut usage = empty_usage(&detail, status);
    usage.fetched_at = Some(autopilot_contracts::js::now_iso());
    usage
}

/// A `Retry-After` header as a wait: delay seconds or an HTTP date.
pub fn retry_after(header: Option<&str>) -> Option<Duration> {
    let header = header?.trim();
    if let Ok(seconds) = header.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = httpdate_ms(header)?;
    Some(Duration::from_millis((at - autopilot_contracts::js::now_ms()).max(0.0) as u64))
}

/// `Sun, 06 Nov 1994 08:49:37 GMT`, the only date form `Retry-After` uses.
fn httpdate_ms(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [_, day, month, year, time, "GMT"] = parts.as_slice() else { return None };
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = MONTHS.iter().position(|m| m == month)? + 1;
    autopilot_contracts::js::parse_date_ms(&format!("{year}-{month:02}-{:0>2}T{time}Z", day))
}

/// What one read said about the provider's rate limit: `None` when it was not
/// rate limited, `Some(wait)` when it was, with the wait the provider asked for.
pub type RateLimitNote = Option<Option<Duration>>;

tokio::task_local! {
    static RATE_LIMIT: std::cell::Cell<RateLimitNote>;
}

fn note_rate_limit(wait: Option<Duration>) {
    let _ = RATE_LIMIT.try_with(|note| note.set(Some(wait)));
}

/// Run one usage read and report whether a provider rate limited it.
pub async fn read_noting_rate_limit<F: std::future::Future>(read: F) -> (F::Output, RateLimitNote) {
    RATE_LIMIT
        .scope(std::cell::Cell::new(None), async move {
            let output = read.await;
            (output, RATE_LIMIT.with(|note| note.get()))
        })
        .await
}

pub async fn fetch_usage_json(url: &str, headers: &[(String, String)]) -> FetchJsonResult {
    fetch_json(url, headers, PROBE_TIMEOUT, false).await
}

/// The response headers of one POST, for a provider that reports allowance in headers.
pub struct HeaderProbeResult {
    pub status: u16,
    pub headers: Option<reqwest::header::HeaderMap>,
    pub error: Option<String>,
}

/// POST a small JSON body and keep only the status and headers. Never fails.
pub async fn post_for_headers(url: &str, headers: &[(String, String)], body: &Value) -> HeaderProbeResult {
    let mut request = crate::http::client().post(url).json(body).timeout(PROBE_TIMEOUT);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    match request.send().await {
        Ok(response) => {
            let status = response.status();
            let headers = response.headers().clone();
            // Drain the body so the connection is released; its content is not needed.
            let _ = response.text().await;
            HeaderProbeResult { status: status.as_u16(), headers: Some(headers), error: (!status.is_success()).then(|| format!("HTTP {}", status.as_u16())) }
        }
        Err(err) => HeaderProbeResult {
            status: 0,
            headers: None,
            error: Some(if err.is_timeout() { format!("request timed out after {}ms", PROBE_TIMEOUT.as_millis()) } else { "network request failed".into() }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn windows_classify_the_allowance() {
        let five_hour = percent_window("five_hour", "5-hour window", Some(&json!({ "utilization": 42.123, "resets_at": 1_800_000_000 })), Some(18000.0)).unwrap();
        assert_eq!(five_hour.used_percent, Some(42.1));
        assert_eq!(five_hour.resets_at.as_deref(), Some("2027-01-15T08:00:00.000Z"));
        assert_eq!(allowance_of(&[five_hour]), HarnessAllowanceKind::Windowed);
        assert_eq!(window_label(Some(172800.0)), "2-day window");
        assert_eq!(window_label(Some(7200.0)), "2-hour window");
    }

    fn response(status: u16, retry_after: Option<&str>) -> FetchJsonResult {
        FetchJsonResult { status, body: Value::Null, retry_after: retry_after.map(str::to_owned), error: Some(format!("HTTP {status}")) }
    }

    #[tokio::test]
    async fn a_rate_limited_read_is_unavailable_and_notes_its_wait() {
        let (usage, note) = read_noting_rate_limit(async { usage_failure("Claude", &response(429, Some("120"))) }).await;
        assert_eq!(usage.status, HarnessUsageStatus::Unavailable);
        assert!(usage.detail.as_deref().unwrap().contains("rate limiting"), "{usage:?}");
        assert!(usage.fetched_at.is_some());
        assert_eq!(note, Some(Some(Duration::from_secs(120))));

        let (usage, note) = read_noting_rate_limit(async { usage_failure("Claude", &response(500, None)) }).await;
        assert_eq!(usage.status, HarnessUsageStatus::Error);
        assert_eq!(note, None);
        // Outside a scope the note is dropped rather than panicking.
        assert_eq!(usage_failure("Codex", &response(429, None)).status, HarnessUsageStatus::Unavailable);
    }

    #[test]
    fn retry_after_reads_seconds_and_dates() {
        assert_eq!(retry_after(Some(" 30 ")), Some(Duration::from_secs(30)));
        assert_eq!(retry_after(Some("Sun, 06 Nov 1994 08:49:37 GMT")), Some(Duration::ZERO));
        assert_eq!(retry_after(Some("soon")), None);
        assert_eq!(retry_after(None), None);
    }
}
