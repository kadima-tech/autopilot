//! The consumption a harness reports in its own event stream.
//!
//! Every harness has its own event shape, but they share the providers'
//! vocabulary (`input_tokens`, `output_tokens`, `total_cost_usd`, …) at the
//! top level or under `usage`. Reading it here keeps each adapter's parser
//! about its own event names.

use autopilot_contracts::views::ReportedRunUsage;
use serde_json::Value;

fn read_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|n| n.is_finite() && *n >= 0.0),
        Value::String(raw) if !raw.trim().is_empty() => raw.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0),
        _ => None,
    }
}

/// The partial reading one event carried, or `None` when it carried none.
pub fn reported_usage_from_event(value: &Value) -> Option<ReportedRunUsage> {
    let root = value.as_object()?;
    let mut candidates = vec![root];
    let nested = |path: &[&str]| -> Option<&serde_json::Map<String, Value>> {
        let mut current = value;
        for key in path {
            current = current.get(key)?;
        }
        current.as_object()
    };
    for path in [&["usage"][..], &["result", "usage"], &["data", "usage"], &["response", "usage"], &["message", "usage"]] {
        if let Some(found) = nested(path) {
            candidates.push(found);
        }
    }
    let first = |keys: &[&str]| -> Option<f64> {
        candidates.iter().find_map(|candidate| keys.iter().find_map(|key| read_number(candidate.get(*key))))
    };

    let mut input = first(&["input_tokens", "inputTokens", "prompt_tokens", "promptTokens"]);
    // Cached input was still consumed: cache writes and reads both count.
    for cache in [
        first(&["cache_creation_input_tokens", "cacheCreationInputTokens"]),
        first(&["cache_read_input_tokens", "cacheReadInputTokens"]),
    ]
    .into_iter()
    .flatten()
    {
        input = Some(input.unwrap_or(0.0) + cache);
    }
    let output = first(&["output_tokens", "outputTokens", "completion_tokens", "completionTokens"]);
    let cost = first(&["total_cost_usd", "totalCostUsd", "cost_usd", "costUsd"]);
    let duration = first(&["duration_ms", "durationMs"]);
    let detail = candidates
        .iter()
        .find_map(|candidate| candidate.get("detail").and_then(Value::as_str).filter(|text| !text.trim().is_empty()).map(str::to_owned));
    if input.is_none() && output.is_none() && cost.is_none() && duration.is_none() {
        return None;
    }
    Some(ReportedRunUsage {
        input_tokens: Some(input),
        output_tokens: Some(output),
        cost_usd: Some(cost),
        duration_ms: Some(duration),
        detail: detail.map(Some),
    })
}

fn flat<T: Clone>(value: &Option<Option<T>>) -> Option<T> {
    value.clone().flatten()
}

/// Keep the latest reported value for each field; never turn a null into a zero.
pub fn merge_reported_usage(current: &ReportedRunUsage, next: &ReportedRunUsage) -> ReportedRunUsage {
    let pick = |before: &Option<Option<f64>>, after: &Option<Option<f64>>| Some(flat(after).or(flat(before)));
    let detail = flat(&next.detail).map(|text| text.trim().to_owned()).filter(|text| !text.is_empty()).or_else(|| flat(&current.detail));
    ReportedRunUsage {
        input_tokens: pick(&current.input_tokens, &next.input_tokens),
        output_tokens: pick(&current.output_tokens, &next.output_tokens),
        cost_usd: pick(&current.cost_usd, &next.cost_usd),
        duration_ms: pick(&current.duration_ms, &next.duration_ms),
        detail: Some(detail),
    }
}

/// An empty reading.
pub fn no_usage() -> ReportedRunUsage {
    ReportedRunUsage { input_tokens: None, output_tokens: None, cost_usd: None, duration_ms: None, detail: None }
}

/// Finish a reading for the `complete` message: fill in the runner's own
/// duration and say plainly when the harness reported no meters at all.
pub fn reportable_usage(current: &ReportedRunUsage, duration_ms: f64) -> ReportedRunUsage {
    let has_meter = flat(&current.input_tokens).is_some() || flat(&current.output_tokens).is_some() || flat(&current.cost_usd).is_some();
    let detail = flat(&current.detail)
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .or_else(|| (!has_meter).then(|| "This harness did not report token usage or cost for this run.".to_owned()));
    ReportedRunUsage {
        input_tokens: current.input_tokens,
        output_tokens: current.output_tokens,
        cost_usd: current.cost_usd,
        duration_ms: Some(Some(flat(&current.duration_ms).unwrap_or_else(|| duration_ms.max(0.0).round()))),
        detail: Some(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_top_level_and_nested_usage() {
        let usage = reported_usage_from_event(&json!({
            "type": "result",
            "total_cost_usd": 0.5,
            "usage": { "input_tokens": 10, "cache_read_input_tokens": 5, "output_tokens": 3 }
        }))
        .unwrap();
        assert_eq!(usage.input_tokens, Some(Some(15.0)));
        assert_eq!(usage.output_tokens, Some(Some(3.0)));
        assert_eq!(usage.cost_usd, Some(Some(0.5)));
        assert!(reported_usage_from_event(&json!({ "type": "x" })).is_none());
    }

    #[test]
    fn merging_keeps_the_latest_and_never_zeroes() {
        let first = reported_usage_from_event(&json!({ "input_tokens": 1, "output_tokens": 2 })).unwrap();
        let second = reported_usage_from_event(&json!({ "input_tokens": 5 })).unwrap();
        let merged = merge_reported_usage(&first, &second);
        assert_eq!(merged.input_tokens, Some(Some(5.0)));
        assert_eq!(merged.output_tokens, Some(Some(2.0)));
        let done = reportable_usage(&no_usage(), 1234.4);
        assert_eq!(done.duration_ms, Some(Some(1234.0)));
        assert_eq!(done.detail, Some(Some("This harness did not report token usage or cost for this run.".into())));
    }
}
