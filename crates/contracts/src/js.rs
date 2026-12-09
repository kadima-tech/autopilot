//! JavaScript semantics the contracts rely on.
//!
//! The wire rules were first written in TypeScript and measure strings in UTF-16 code units, trim ECMAScript
//! whitespace and parse integers with `parseInt`. Ports call these instead of
//! Rust's own (different) definitions, so a limit or a cut lands in the same place.

pub use crate::schema::{js_is_whitespace as is_whitespace, js_length as length, js_number as number, js_trim as trim, json_number as number_value};

/// `Number.parseInt(text, 10)`: leading whitespace, an optional sign, then the
/// longest run of digits; NaN when there are none.
pub fn parse_int(text: &str) -> f64 {
    let rest = trim(text);
    let (sign, digits) = match rest.as_bytes().first() {
        Some(b'-') => (-1.0, &rest[1..]),
        Some(b'+') => (1.0, &rest[1..]),
        _ => (1.0, rest),
    };
    let run: String = digits.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if run.is_empty() {
        return f64::NAN;
    }
    sign * run.parse::<f64>().unwrap_or(f64::NAN)
}

/// The UTF-16 units of `text` from `start` to `end`, like `String.prototype.slice`
/// with non-negative bounds. A cut through a surrogate pair becomes U+FFFD, the
/// one place Rust cannot hold what JavaScript would.
pub fn slice(text: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

/// `text.slice(0, max)` in UTF-16 units.
pub fn truncate(text: &str, max: usize) -> String {
    if length(text) <= max {
        text.to_string()
    } else {
        slice(text, 0, max)
    }
}

/// `a.localeCompare(b)` for the ASCII-heavy names the contracts sort: compare
/// case-insensitively first, then lower case before upper, as ICU's root
/// collation does for these inputs.
pub fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| b.cmp(a))
}

/// JavaScript truthiness of a JSON value (`null`, `false`, `0`, `""` are falsy).
pub fn truthy(value: Option<&serde_json::Value>) -> bool {
    use serde_json::Value;
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

/// `String(value)` for a JSON value; `None` for `undefined`/`null`, which
/// callers replace with their own fallback.
pub fn to_string(value: Option<&serde_json::Value>) -> Option<String> {
    use serde_json::Value;
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Bool(flag)) => Some(flag.to_string()),
        Some(Value::Number(number)) => Some(number.as_f64().map(crate::schema::js_number).unwrap_or_else(|| number.to_string())),
        Some(Value::Array(items)) => {
            Some(items.iter().map(|item| to_string(Some(item)).unwrap_or_default()).collect::<Vec<_>>().join(","))
        }
        Some(Value::Object(_)) => Some("[object Object]".to_string()),
    }
}

/// `Number(value)` for a JSON value; `None` is `undefined` (NaN).
pub fn to_number(value: Option<&serde_json::Value>) -> f64 {
    use serde_json::Value;
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let text = trim(text);
            if text.is_empty() {
                0.0
            } else {
                text.parse().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Array(items)) if items.is_empty() => 0.0,
        Some(Value::Array(items)) if items.len() == 1 => to_number(Some(&Value::String(to_string(items.first()).unwrap_or_default()))),
        Some(_) => f64::NAN,
    }
}

/// `Date.parse` for the ISO-8601 forms the control plane writes
/// (`2026-11-16`, `2026-11-16T09:30:00Z`, `…T09:30:00.123+01:00`): epoch
/// milliseconds, or `None` where JavaScript would answer NaN. A date-only
/// string is UTC and a date-time without an offset is read as UTC too (the
/// control plane always writes one).
pub fn parse_date_ms(text: &str) -> Option<f64> {
    let text = text.trim();
    let bytes = text.as_bytes();
    let digits = |from: usize, len: usize| -> Option<i64> {
        let part = text.get(from..from + len)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let year = digits(0, 4)?;
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let month = digits(5, 2)?;
    let day = digits(8, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (mut hour, mut minute, mut second, mut millis, mut offset_minutes) = (0, 0, 0, 0.0, 0i64);
    let mut rest = &text[10..];
    if !rest.is_empty() {
        let tail = rest.strip_prefix('T').or_else(|| rest.strip_prefix(' '))?;
        let t = tail.as_bytes();
        if t.len() < 5 || t[2] != b':' {
            return None;
        }
        hour = tail[0..2].parse().ok()?;
        minute = tail[3..5].parse().ok()?;
        rest = &tail[5..];
        if let Some(after) = rest.strip_prefix(':') {
            second = after.get(0..2)?.parse().ok()?;
            rest = &after[2..];
            if let Some(fraction) = rest.strip_prefix('.') {
                let run: String = fraction.chars().take_while(char::is_ascii_digit).collect();
                if run.is_empty() {
                    return None;
                }
                millis = format!("0.{run}").parse::<f64>().ok()? * 1000.0;
                rest = &fraction[run.len()..];
            }
        }
        match rest {
            "" | "Z" | "z" => {}
            zone => {
                let sign = match zone.as_bytes()[0] {
                    b'+' => 1,
                    b'-' => -1,
                    _ => return None,
                };
                let zone = zone[1..].replace(':', "");
                if zone.len() != 4 || !zone.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                offset_minutes = sign * (zone[0..2].parse::<i64>().ok()? * 60 + zone[2..4].parse::<i64>().ok()?);
            }
        }
        if hour > 24 || minute > 59 || second > 59 {
            return None;
        }
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_minutes * 60;
    Some(seconds as f64 * 1000.0 + millis.floor())
}

/// `new Date(ms).toISOString()`: `2026-11-16T09:30:00.123Z`.
pub fn iso_from_ms(ms: f64) -> String {
    let total = ms.floor() as i64;
    let millis = total.rem_euclid(1000);
    let seconds = total.div_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let secs = seconds.rem_euclid(86_400);
    // Civil date from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// `new Date().toISOString()`.
pub fn now_iso() -> String {
    iso_from_ms(now_ms())
}

/// Milliseconds since the epoch, like `Date.now()`.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

/// JavaScript has one number type: a whole float prints without its `.0`.
fn as_javascript(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Number(number) => match number.as_f64() {
            Some(float) if !number.is_i64() && !number.is_u64() && float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0 => {
                Value::from(float as i64)
            }
            _ => value.clone(),
        },
        Value::Array(items) => Value::Array(items.iter().map(as_javascript).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), as_javascript(value))).collect()),
        other => other.clone(),
    }
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &serde_json::Value) -> String {
    serde_json::to_string(&as_javascript(value)).unwrap_or_default()
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(&as_javascript(value)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_parse_like_date_parse() {
        assert_eq!(parse_date_ms("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(parse_date_ms("2026-11-16T09:30:00.123Z"), Some(1_794_821_400_123.0));
        assert_eq!(parse_date_ms("2026-11-16T10:30:00+01:00"), parse_date_ms("2026-11-16T09:30:00Z"));
        assert_eq!(parse_date_ms("2026-11-16"), parse_date_ms("2026-11-16T00:00:00Z"));
        assert_eq!(parse_date_ms("yesterday"), None);
    }

    #[test]
    fn iso_strings_round_trip() {
        assert_eq!(iso_from_ms(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(1_794_821_400_123.0), "2026-11-16T09:30:00.123Z");
        assert_eq!(iso_from_ms(951_782_400_000.0), "2000-02-29T00:00:00.000Z");
        let now = now_ms().floor();
        assert_eq!(parse_date_ms(&iso_from_ms(now)), Some(now));
    }


    #[test]
    fn parse_int_reads_a_leading_integer() {
        assert_eq!(parse_int(" 42px"), 42.0);
        assert_eq!(parse_int("-7"), -7.0);
        assert!(parse_int("px").is_nan());
    }

    #[test]
    fn slices_count_utf16_units() {
        assert_eq!(slice("a😀b", 0, 3), "a😀");
        assert_eq!(truncate("abc", 2), "ab");
    }

    #[test]
    fn locale_compare_ignores_case_first() {
        assert_eq!(locale_compare("apple", "Banana"), std::cmp::Ordering::Less);
        assert_eq!(locale_compare("a", "A"), std::cmp::Ordering::Less);
    }
}
