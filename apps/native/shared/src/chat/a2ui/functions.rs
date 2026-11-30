//! Evaluating dynamic values: literals, data bindings (`{"@path"}`) and calls
//! of the basic catalog's functions (`{"@call"}`), including `formatString`'s
//! `${…}` interpolation.
//!
//! Evaluation is pure and takes the data model, the collection scope and the
//! activation state as input. The one side effect, `openUrl`, is returned as
//! an [`Effect`] for the host to carry out.

use super::catalog::function_spec;
use super::data::{self, text};
use super::regex_dialect::Pattern;
use crate::locale::{self, Locale};
use serde_json::{json, Map, Number, Value};
use std::cell::RefCell;

const MAX_DEPTH: usize = 32;

/// What a failed evaluation is reported as.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalError {
    /// `EXPRESSION_ERROR` or `EXECUTION_ERROR`.
    pub code: &'static str,
    pub message: String,
}

pub fn expression(message: impl Into<String>) -> EvalError {
    EvalError {
        code: "EXPRESSION_ERROR",
        message: message.into(),
    }
}

pub fn execution(message: impl Into<String>) -> EvalError {
    EvalError {
        code: "EXECUTION_ERROR",
        message: message.into(),
    }
}

pub type Eval = Result<Value, EvalError>;

/// Something the host must do once an action's evaluation succeeds.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    OpenUrl(String),
}

/// Where a value is evaluated.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub data: &'a Value,
    /// The collection scope: absolute tokens of the current template item.
    pub scope: &'a [String],
    /// The 0-based index of each enclosing template item, outermost first.
    pub indices: &'a [usize],
    /// Whether a user gesture is running this (an action, not a binding).
    pub activated: bool,
    pub effects: &'a RefCell<Vec<Effect>>,
    depth: usize,
}

impl<'a> Ctx<'a> {
    pub fn new(
        data: &'a Value,
        scope: &'a [String],
        indices: &'a [usize],
        activated: bool,
        effects: &'a RefCell<Vec<Effect>>,
    ) -> Self {
        Self {
            data,
            scope,
            indices,
            activated,
            effects,
            depth: 0,
        }
    }

    fn deeper(&self) -> Result<Self, EvalError> {
        if self.depth >= MAX_DEPTH {
            return Err(execution("expression nesting is too deep"));
        }
        Ok(Self {
            depth: self.depth + 1,
            ..*self
        })
    }

    fn lookup(&self, path: &str) -> Value {
        data::get(self.data, &data::resolve(path, self.scope))
            .cloned()
            .unwrap_or(Value::Null)
    }
}

/// Evaluate a `DynamicValue`: a literal, a `{"@path"}` binding or a
/// `{"@call"}` function call. Literal objects have `@@` keys unescaped.
pub fn eval(value: &Value, cx: &Ctx) -> Eval {
    match value {
        Value::Object(map) => {
            if let Some(path) = map.get("@path") {
                return Ok(cx.lookup(path.as_str().unwrap_or("")));
            }
            if let Some(name) = map.get("@call") {
                let name = name.as_str().unwrap_or("");
                let args = map.get("args").and_then(Value::as_object);
                return call(name, &Raw { args, cx: cx.deeper()? }, cx);
            }
            Ok(Value::Object(
                map.iter()
                    .map(|(k, v)| (k.strip_prefix('@').filter(|_| k.starts_with("@@")).unwrap_or(k).to_owned(), v.clone()))
                    .collect(),
            ))
        }
        other => Ok(other.clone()),
    }
}

// ---- coercions -----------------------------------------------------------------

/// `DynamicBoolean` coercion (A2UI "Any value → boolean").
pub fn to_bool(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Object(map) => map.get("valid").and_then(Value::as_bool).unwrap_or(false),
        Value::String(s) => s.eq_ignore_ascii_case("true"),
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        _ => false,
    }
}

pub fn to_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok().filter(|n: &f64| n.is_finite()),
        _ => None,
    }
}

fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        Value::from(n as i64)
    } else {
        Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

// ---- argument sources ----------------------------------------------------------

/// The arguments of a call, however they were written.
trait Args {
    fn arg(&self, name: &str) -> Option<Eval>;
    /// The elements of a list argument, each evaluated.
    fn list(&self, name: &str) -> Option<Result<Vec<Value>, EvalError>>;
}

/// Arguments as written in a payload: evaluated on demand.
struct Raw<'a> {
    args: Option<&'a Map<String, Value>>,
    cx: Ctx<'a>,
}

impl Args for Raw<'_> {
    fn arg(&self, name: &str) -> Option<Eval> {
        self.args?.get(name).map(|v| eval(v, &self.cx))
    }

    fn list(&self, name: &str) -> Option<Result<Vec<Value>, EvalError>> {
        let items = self.args?.get(name)?;
        Some(match items {
            Value::Array(items) => items.iter().map(|v| eval(v, &self.cx)).collect(),
            _ => Err(expression(format!("`{name}` must be a list"))),
        })
    }
}

/// Arguments already evaluated (inside `${…}`), so a data value that looks
/// like a binding is never read as one.
struct Evaluated(Vec<(String, Value)>);

impl Args for Evaluated {
    fn arg(&self, name: &str) -> Option<Eval> {
        self.0.iter().find(|(k, _)| k == name).map(|(_, v)| Ok(v.clone()))
    }

    fn list(&self, name: &str) -> Option<Result<Vec<Value>, EvalError>> {
        let (_, value) = self.0.iter().find(|(k, _)| k == name)?;
        Some(match value {
            Value::Array(items) => Ok(items.clone()),
            _ => Err(expression(format!("`{name}` must be a list"))),
        })
    }
}

fn need(args: &dyn Args, name: &str) -> Eval {
    args.arg(name)
        .unwrap_or_else(|| Err(expression(format!("`{name}` is required"))))
}

fn string_arg(args: &dyn Args, name: &str) -> Result<String, EvalError> {
    Ok(text(&need(args, name)?))
}

fn opt_number(args: &dyn Args, name: &str) -> Result<Option<f64>, EvalError> {
    match args.arg(name) {
        None => Ok(None),
        Some(value) => Ok(to_number(&value?)),
    }
}

fn valid(valid: bool) -> Value {
    json!({ "valid": valid })
}

// ---- function dispatch ---------------------------------------------------------

/// Run the basic catalog function `name`.
fn call(name: &str, args: &dyn Args, cx: &Ctx) -> Eval {
    if name == "@index" {
        let index = *cx
            .indices
            .last()
            .ok_or_else(|| execution("`@index` is only available inside a list template"))?;
        let offset = opt_number(args, "offset")?.unwrap_or(0.0);
        return Ok(number(index as f64 + offset));
    }
    let spec = function_spec(name).ok_or_else(|| expression(format!("`{name}` is not a function of the basic catalog")))?;
    if spec.requires_user_activation && !cx.activated {
        return Err(expression(format!("`{name}` runs only from a user action")));
    }
    match name {
        "required" => {
            let value = need(args, "value")?;
            Ok(valid(!(value.is_null()
                || value.as_str().is_some_and(str::is_empty)
                || value.as_array().is_some_and(Vec::is_empty))))
        }
        "regex" => {
            let pattern = string_arg(args, "pattern")?;
            let pattern = Pattern::new(&pattern).map_err(|why| expression(format!("regex pattern rejected: {why}")))?;
            Ok(valid(pattern.is_match(&string_arg(args, "value")?)))
        }
        "email" => {
            let pattern = Pattern::new(r"^[^\s@]+@[^\s@]+\.[^\s@]+$").map_err(expression)?;
            Ok(valid(pattern.is_match(&string_arg(args, "value")?)))
        }
        "length" => {
            let length = string_arg(args, "value")?.chars().count() as f64;
            let min = opt_number(args, "min")?;
            let max = opt_number(args, "max")?;
            Ok(valid(min.is_none_or(|m| length >= m) && max.is_none_or(|m| length <= m)))
        }
        "numeric" => {
            let value = to_number(&need(args, "value")?);
            let min = opt_number(args, "min")?;
            let max = opt_number(args, "max")?;
            Ok(valid(value.is_some_and(|v| min.is_none_or(|m| v >= m) && max.is_none_or(|m| v <= m))))
        }
        "formatString" => Ok(Value::String(format_string(&string_arg(args, "value")?, cx)?)),
        "formatNumber" => {
            let value = to_number(&need(args, "value")?).unwrap_or(0.0);
            let decimals = opt_number(args, "decimals")?;
            let grouping = args.arg("grouping").transpose()?.is_none_or(|g| to_bool(&g));
            Ok(Value::String(locale::current().number(value, decimals, grouping, 3)))
        }
        "formatCurrency" => {
            let value = to_number(&need(args, "value")?).unwrap_or(0.0);
            let code = string_arg(args, "currency")?.to_uppercase();
            let decimals = opt_number(args, "decimals")?.unwrap_or_else(|| locale::currency_decimals(&code));
            let grouping = args.arg("grouping").transpose()?.is_none_or(|g| to_bool(&g));
            Ok(Value::String(locale::current().currency(value, &code, decimals, grouping)))
        }
        "formatDate" => {
            let value = need(args, "value")?;
            let pattern = string_arg(args, "format")?;
            let moment = Moment::from_value(&value).ok_or_else(|| expression("formatDate needs an ISO 8601 date or a timestamp"))?;
            Ok(Value::String(format_date(&moment, &pattern, &locale::current())))
        }
        "pluralize" => {
            let count = to_number(&need(args, "value")?).unwrap_or(0.0);
            let category = if count == 0.0 && args.arg("zero").is_some() {
                "zero"
            } else if count == 1.0 {
                "one"
            } else {
                "other"
            };
            let chosen = match args.arg(category) {
                Some(value) => value?,
                None => need(args, "other")?,
            };
            Ok(Value::String(text(&chosen)))
        }
        "openUrl" => {
            let url = string_arg(args, "url")?;
            let url = url.trim();
            if !is_web_url(url) {
                return Err(expression("openUrl only opens absolute http: and https: URLs"));
            }
            cx.effects.borrow_mut().push(Effect::OpenUrl(url.to_owned()));
            Ok(Value::Null)
        }
        "and" | "or" => {
            let values = args
                .list("values")
                .unwrap_or_else(|| Err(expression("`values` is required")))?;
            let mut flags = values.iter().map(to_bool);
            Ok(Value::Bool(if name == "and" { flags.all(|f| f) } else { flags.any(|f| f) }))
        }
        "not" => Ok(Value::Bool(!to_bool(&need(args, "value")?))),
        other => Err(expression(format!("`{other}` has no implementation"))),
    }
}

/// An absolute `http(s)://host/…` URL (the media and `openUrl` allowlist).
pub fn is_web_url(url: &str) -> bool {
    if hides_in_prefix(url) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    ["http://", "https://"]
        .iter()
        .find_map(|scheme| lower.strip_prefix(scheme))
        .is_some_and(|rest| rest.chars().next().is_some_and(|c| !matches!(c, '/' | '\\' | '?' | '#')))
}

/// A tab or line break among the first characters: URL parsers drop them, so
/// `ht\ttps://host` would load as `https://host` after passing a check that
/// did not. Such a URL is refused outright.
fn hides_in_prefix(url: &str) -> bool {
    url.chars().take(16).any(|c| matches!(c, '\t' | '\n' | '\r'))
}

/// Whether `url` may be loaded as media: `http(s)://`, `data:` or a relative
/// path that stays on the same host (A2UI "Media URLs").
pub fn is_media_url(url: &str) -> bool {
    let url = url.trim_matches(|c: char| c.is_whitespace() || c.is_control());
    if url.is_empty() || hides_in_prefix(url) {
        return false;
    }
    let cleaned: String = url.chars().take(16).collect();
    let lower = cleaned.to_ascii_lowercase();
    if lower.starts_with("data:") {
        return true;
    }
    if lower.starts_with("http:") || lower.starts_with("https:") {
        return is_web_url(url);
    }
    if let Some(colon) = lower.find(':') {
        // Any other scheme (a `:` before the first `/`, `?` or `#`).
        if !lower[..colon].contains(['/', '?', '#']) {
            return false;
        }
    }
    let slashes: String = cleaned.chars().map(|c| if c == '\\' { '/' } else { c }).take(2).collect();
    slashes != "//"
}

// ---- formatString ----------------------------------------------------------------

fn format_string(template: &str, cx: &Ctx) -> Result<String, EvalError> {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] == '\\' && chars[at..].starts_with(&['\\', '$', '{']) {
            out.push_str("${");
            at += 3;
        } else if chars[at] == '$' && chars.get(at + 1) == Some(&'{') {
            let end = matching_brace(&chars, at + 2).ok_or_else(|| expression("an interpolation `${` is not closed"))?;
            let inner: String = chars[at + 2..end].iter().collect();
            out.push_str(&text(&Expr::new(&inner, cx).value()?));
            at = end + 1;
        } else {
            out.push(chars[at]);
            at += 1;
        }
    }
    Ok(out)
}

/// The index of the `}` that closes a `${` whose body starts at `from`.
fn matching_brace(chars: &[char], from: usize) -> Option<usize> {
    let (mut depth, mut quote) = (1, None);
    let mut at = from;
    while at < chars.len() {
        let c = chars[at];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '\'' | '"' => quote = Some(c),
                '$' if chars.get(at + 1) == Some(&'{') => {
                    depth += 1;
                    at += 1;
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at);
                    }
                }
                _ => {}
            },
        }
        at += 1;
    }
    None
}

/// The body of one `${…}`: a literal, a data path or a named-argument call.
struct Expr<'a> {
    chars: Vec<char>,
    at: usize,
    cx: Ctx<'a>,
}

impl<'a> Expr<'a> {
    fn new(source: &str, cx: &Ctx<'a>) -> Self {
        Self {
            chars: source.chars().collect(),
            at: 0,
            cx: *cx,
        }
    }

    fn value(&mut self) -> Eval {
        self.cx = self.cx.deeper()?;
        let value = self.parse_value()?;
        self.skip_space();
        if self.at != self.chars.len() {
            return Err(expression("unexpected text in an interpolation"));
        }
        Ok(value)
    }

    fn skip_space(&mut self) {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn parse_value(&mut self) -> Eval {
        self.skip_space();
        match self.peek() {
            None => Err(expression("an interpolation is empty")),
            Some(q @ ('\'' | '"')) => {
                self.at += 1;
                let start = self.at;
                while self.peek().is_some_and(|c| c != q) {
                    self.at += 1;
                }
                if self.peek() != Some(q) {
                    return Err(expression("a quoted string is not closed"));
                }
                let literal: String = self.chars[start..self.at].iter().collect();
                self.at += 1;
                Ok(Value::String(literal))
            }
            Some('$') if self.chars.get(self.at + 1) == Some(&'{') => {
                let end = matching_brace(&self.chars, self.at + 2).ok_or_else(|| expression("an interpolation is not closed"))?;
                let inner: String = self.chars[self.at + 2..end].iter().collect();
                self.at = end + 1;
                Expr::new(&inner, &self.cx).value()
            }
            Some(_) => {
                let start = self.at;
                while self.peek().is_some_and(|c| !matches!(c, '(' | ')' | ',' | ':') && !c.is_whitespace()) {
                    self.at += 1;
                }
                let word: String = self.chars[start..self.at].iter().collect();
                if self.peek() == Some('(') {
                    self.at += 1;
                    return self.call(&word);
                }
                Ok(match word.as_str() {
                    "true" => Value::Bool(true),
                    "false" => Value::Bool(false),
                    "null" => Value::Null,
                    w if w.parse::<f64>().is_ok() => number(w.parse().unwrap_or(0.0)),
                    w => self.cx.lookup(w),
                })
            }
        }
    }

    fn call(&mut self, name: &str) -> Eval {
        let mut args = Vec::new();
        loop {
            self.skip_space();
            match self.peek() {
                Some(')') => {
                    self.at += 1;
                    break;
                }
                Some(',') => {
                    self.at += 1;
                }
                Some(_) => {
                    let start = self.at;
                    while self.peek().is_some_and(|c| c != ':' && c != ')' && c != ',') {
                        self.at += 1;
                    }
                    if self.peek() != Some(':') {
                        return Err(expression("function arguments must be named, like `name: value`"));
                    }
                    let key: String = self.chars[start..self.at].iter().collect();
                    self.at += 1;
                    let value = self.parse_value()?;
                    args.push((key.trim().to_owned(), value));
                }
                None => return Err(expression("a function call is not closed")),
            }
        }
        call(name, &Evaluated(args), &self.cx)
    }
}

// ---- dates -----------------------------------------------------------------------

/// A calendar moment: the wall-clock fields as written, and the UTC offset
/// they were written in when they name an instant (`Z`, `±HH:MM`, or a
/// timestamp). Without an offset the fields are a local date and time that
/// belongs to no particular zone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Seconds east of UTC, when the moment is an instant.
    pub offset: Option<i32>,
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The days in month `m` (1–12) of year `y`.
pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

impl Moment {
    /// Midnight at the start of a calendar date, in no zone.
    pub fn date(year: i64, month: u32, day: u32) -> Self {
        Self { year, month, day, hour: 0, minute: 0, second: 0, offset: None }
    }

    pub fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Number(n) => Some(Self::from_millis(n.as_f64()? as i64)),
            Value::String(s) => Self::parse(s),
            _ => None,
        }
    }

    /// The instant `ms` milliseconds after 1970, in UTC.
    pub fn from_millis(ms: i64) -> Self {
        Self::at(ms.div_euclid(1000), 0)
    }

    /// The instant at Unix time `secs`, as the wall clock `offset` seconds
    /// east of UTC shows it.
    fn at(secs: i64, offset: i32) -> Self {
        let local = secs + i64::from(offset);
        let (year, month, day) = civil_from_days(local.div_euclid(86400));
        let rest = local.rem_euclid(86400);
        Self {
            year,
            month,
            day,
            hour: (rest / 3600) as u32,
            minute: (rest % 3600 / 60) as u32,
            second: (rest % 60) as u32,
            offset: Some(offset),
        }
    }

    /// The Unix time of an instant; `None` for a moment without an offset.
    pub fn unix(&self) -> Option<i64> {
        let wall = days_from_civil(self.year, self.month, self.day) * 86400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second);
        self.offset.map(|offset| wall - i64::from(offset))
    }

    /// The same instant on `locale`'s clock. A moment without an offset is
    /// a local date and time already, and stays as written.
    pub fn local(&self, locale: &Locale) -> Self {
        match self.unix() {
            Some(secs) => Self::at(secs, (locale.offset_at)(secs)),
            None => *self,
        }
    }

    /// `YYYY-MM-DD`, `YYYY-MM-DDTHH:mm[:ss[.fff]][Z|±HH[:MM]]` or `HH:mm[:ss]`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (date, time) = match text.split_once(['T', 't', ' ']) {
            Some((d, t)) => (Some(d), Some(t)),
            None if text.contains(':') => (None, Some(text)),
            None => (Some(text), None),
        };
        let (year, month, day) = match date {
            Some(date) => {
                let mut parts = date.split('-');
                let y: i64 = parts.next()?.parse().ok()?;
                let m: u32 = parts.next()?.parse().ok()?;
                let d: u32 = parts.next()?.parse().ok()?;
                if parts.next().is_some() || !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
                    return None;
                }
                (y, m, d)
            }
            None => (1970, 1, 1),
        };
        let mut moment = Self::date(year, month, day);
        let Some(time) = time else {
            return Some(moment);
        };
        let (clock, offset) = if let Some(clock) = time.strip_suffix(['Z', 'z']) {
            (clock, Some(0))
        } else if let Some(at) = time.rfind(['+', '-']).filter(|at| *at > 0) {
            let sign = if time.as_bytes()[at] == b'-' { -1 } else { 1 };
            let zone = &time[at + 1..];
            let (h, m) = zone.split_once(':').unwrap_or(if zone.len() == 4 { zone.split_at(2) } else { (zone, "0") });
            let (h, m) = (h.parse::<i32>().ok().filter(|h| *h < 24)?, m.parse::<i32>().ok().filter(|m| *m < 60)?);
            (&time[..at], Some(sign * (h * 3600 + m * 60)))
        } else {
            (time, None)
        };
        let mut parts = clock.split(':');
        moment.hour = parts.next()?.parse().ok().filter(|h| *h < 24)?;
        moment.minute = parts.next()?.parse().ok().filter(|m| *m < 60)?;
        if let Some(seconds) = parts.next() {
            moment.second = seconds.split(['.', ',']).next()?.parse().ok().filter(|s| *s < 60)?;
        }
        moment.offset = offset;
        Some(moment)
    }

    /// 0 for Sunday through 6 for Saturday.
    pub fn weekday(&self) -> usize {
        (days_from_civil(self.year, self.month, self.day) + 4).rem_euclid(7) as usize
    }

    /// Format with a Unicode TR35 pattern (`yyyy-MM-dd`, `h:mm a`, `EEEE, d
    /// MMMM`, …) in `locale`'s names, on the fields as they are (see
    /// [`Moment::local`]).
    pub fn format_in(&self, pattern: &str, locale: &Locale) -> String {
        let chars: Vec<char> = pattern.chars().collect();
        let mut out = String::new();
        let mut at = 0;
        while at < chars.len() {
            let c = chars[at];
            if c == '\'' {
                at += 1;
                if chars.get(at) == Some(&'\'') {
                    out.push('\'');
                    at += 1;
                    continue;
                }
                while at < chars.len() && chars[at] != '\'' {
                    out.push(chars[at]);
                    at += 1;
                }
                at += 1;
                continue;
            }
            let run = chars[at..].iter().take_while(|x| **x == c).count();
            at += run;
            let pad = |n: i64| format!("{n:0>width$}", width = run.max(1));
            let hour12 = i64::from((self.hour + 11) % 12 + 1);
            let month = self.month as usize - 1;
            out.push_str(&match c {
                'y' if run == 2 => format!("{:02}", self.year.rem_euclid(100)),
                'y' => pad(self.year),
                'M' | 'L' => match run {
                    1 | 2 => pad(i64::from(self.month)),
                    3 => locale.short_months[month].clone(),
                    _ => locale.months[month].clone(),
                },
                'd' => pad(i64::from(self.day)),
                'E' | 'c' if run <= 3 => locale.short_weekdays[self.weekday()].clone(),
                'E' | 'c' => locale.weekdays[self.weekday()].clone(),
                'h' => pad(hour12),
                'H' => pad(i64::from(self.hour)),
                'K' => pad(i64::from(self.hour % 12)),
                'k' => pad(i64::from((self.hour + 23) % 24 + 1)),
                'm' => pad(i64::from(self.minute)),
                's' => pad(i64::from(self.second)),
                'a' => if self.hour < 12 { &locale.am } else { &locale.pm }.clone(),
                'Z' | 'X' | 'x' | 'z' => match self.offset {
                    Some(0) if c == 'X' => "Z".to_owned(),
                    Some(offset) => {
                        let sign = if offset < 0 { '-' } else { '+' };
                        let (h, m) = (offset.abs() / 3600, offset.abs() % 3600 / 60);
                        match (c, run) {
                            ('z', _) => format!("GMT{sign}{h}{}", if m > 0 { format!(":{m:02}") } else { String::new() }),
                            ('Z', 1..=3) | ('X' | 'x', 2) => format!("{sign}{h:02}{m:02}"),
                            ('X' | 'x', 1) => format!("{sign}{h:02}"),
                            _ => format!("{sign}{h:02}:{m:02}"),
                        }
                    }
                    None => String::new(),
                },
                other => other.to_string().repeat(run),
            });
        }
        out
    }
}

/// `formatDate`: an instant is shown on the user's clock, in their locale's
/// names; a date or time written without an offset is shown as written.
/// The pattern `ISO` gives the instant in UTC as ISO 8601.
fn format_date(moment: &Moment, pattern: &str, locale: &Locale) -> String {
    if pattern == "ISO" {
        let utc = moment.unix().map_or(*moment, |secs| Moment::at(secs, 0));
        return utc.format_in("yyyy-MM-dd'T'HH:mm:ss'.000Z'", locale);
    }
    moment.local(locale).format_in(pattern, locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(value: Value, data: Value) -> Eval {
        run_in(value, data, &[], &[], false)
    }

    fn run_in(value: Value, data: Value, scope: &[String], indices: &[usize], activated: bool) -> Eval {
        let effects = RefCell::new(Vec::new());
        eval(&value, &Ctx::new(&data, scope, indices, activated, &effects))
    }

    fn fs(template: &str, data: Value) -> Value {
        run(json!({"@call": "formatString", "args": {"value": template}}), data).unwrap()
    }

    #[test]
    fn bindings_read_the_data_model_and_the_scope() {
        let data = json!({"company": "Acme", "emp": [{"name": "Ada"}]});
        assert_eq!(run(json!({"@path": "/company"}), data.clone()), Ok(json!("Acme")));
        assert_eq!(run(json!({"@path": "/missing"}), data.clone()), Ok(Value::Null));
        let scope = vec!["emp".to_owned(), "0".to_owned()];
        assert_eq!(run_in(json!({"@path": "name"}), data, &scope, &[0], false), Ok(json!("Ada")));
    }

    #[test]
    fn data_that_looks_like_a_directive_is_never_evaluated() {
        let data = json!({"trick": {"@path": "/secret"}, "secret": "s3"});
        let out = fs("${/trick}", data);
        assert_eq!(out, json!(r#"{"@path":"/secret"}"#));
        assert_eq!(run(json!({"@@path": 1}), json!({})), Ok(json!({"@path": 1})));
    }

    #[test]
    fn format_string_interpolates_paths_calls_and_escapes() {
        let data = json!({"user": {"first": "Ada"}, "n": 3, "date": "2026-01-16"});
        assert_eq!(fs("Hello, ${/user/first}!", data.clone()), json!("Hello, Ada!"));
        assert_eq!(fs(r"literal \${/user/first}", data.clone()), json!("literal ${/user/first}"));
        assert_eq!(fs("${/n} items, ${/nothing}.", data.clone()), json!("3 items, ."));
        assert_eq!(
            fs("${formatDate(value:${/date}, format:'MMM dd, yyyy')}", data.clone()),
            json!("Jan 16, 2026")
        );
        assert_eq!(fs("${formatNumber(value: 1234567.891, decimals: 1)}", data.clone()), json!("1,234,567.9"));
        assert_eq!(fs("${ 'quoted' } ${true}", data), json!("quoted true"));
        let effects = RefCell::new(Vec::new());
        let data = json!({});
        let cx = Ctx::new(&data, &[], &[], false, &effects);
        assert!(format_string("${oops(", &cx).is_err());
        assert!(format_string("${nope()}", &cx).is_err());
    }

    #[test]
    fn index_is_only_available_in_a_template() {
        let call = json!({"@call": "@index", "args": {"offset": 1}});
        assert_eq!(run_in(call.clone(), json!({}), &[], &[2], false), Ok(json!(3)));
        let err = run(call, json!({})).unwrap_err();
        assert_eq!(err.code, "EXECUTION_ERROR");
        assert_eq!(
            run_in(json!({"@call": "formatString", "args": {"value": "#${@index(offset: 1)}"}}), json!({}), &[], &[0, 4], false),
            Ok(json!("#5"))
        );
    }

    #[test]
    fn validation_functions_return_validation_results() {
        let call = |name: &str, args: Value| run(json!({"@call": name, "args": args}), json!({"v": "ada@example.com"}));
        assert_eq!(call("required", json!({"value": ""})), Ok(json!({"valid": false})));
        assert_eq!(call("required", json!({"value": {"@path": "/v"}})), Ok(json!({"valid": true})));
        assert_eq!(call("required", json!({"value": []})), Ok(json!({"valid": false})));
        assert_eq!(call("email", json!({"value": {"@path": "/v"}})), Ok(json!({"valid": true})));
        assert_eq!(call("email", json!({"value": "nope"})), Ok(json!({"valid": false})));
        assert_eq!(call("length", json!({"value": "abc", "min": 2, "max": 3})), Ok(json!({"valid": true})));
        assert_eq!(call("length", json!({"value": "abcd", "max": 3})), Ok(json!({"valid": false})));
        assert_eq!(call("numeric", json!({"value": "5", "min": 1, "max": 4})), Ok(json!({"valid": false})));
        assert_eq!(call("numeric", json!({"value": "x", "min": 1})), Ok(json!({"valid": false})));
        assert_eq!(call("regex", json!({"value": "abc", "pattern": "^a"})), Ok(json!({"valid": true})));
        assert_eq!(call("regex", json!({"value": "abc", "pattern": r"(a+)+$"})).unwrap_err().code, "EXPRESSION_ERROR");
    }

    #[test]
    fn logic_functions_coerce_to_booleans() {
        let and = json!({"@call": "and", "args": {"values": [
            {"@call": "required", "args": {"value": "x"}}, "TRUE", 2]}});
        assert_eq!(run(and, json!({})), Ok(json!(true)));
        let or = json!({"@call": "or", "args": {"values": [false, "hello"]}});
        assert_eq!(run(or, json!({})), Ok(json!(false)));
        assert_eq!(run(json!({"@call": "not", "args": {"value": 0}}), json!({})), Ok(json!(true)));
        for (value, expected) in [(json!(null), false), (json!("false"), false), (json!(0), false), (json!([1]), false), (json!(0.5), true)] {
            assert_eq!(to_bool(&value), expected, "{value}");
        }
    }

    #[test]
    fn formatting_functions() {
        let call = |name: &str, args: Value| run(json!({"@call": name, "args": args}), json!({})).unwrap();
        assert_eq!(call("formatNumber", json!({"value": 1234.5})), json!("1,234.5"));
        assert_eq!(call("formatNumber", json!({"value": 1234.5, "grouping": false})), json!("1234.5"));
        assert_eq!(call("formatCurrency", json!({"value": 1234.5, "currency": "USD"})), json!("$1,234.50"));
        assert_eq!(call("formatCurrency", json!({"value": -3, "currency": "EUR"})), json!("-€3.00"));
        assert_eq!(call("formatDate", json!({"value": "2026-01-16T14:30:00Z", "format": "EEEE, d MMMM h:mm a"})), json!("Friday, 16 January 2:30 PM"));
        assert_eq!(call("formatDate", json!({"value": "2026-01-16T14:30:00+02:00", "format": "HH:mm"})), json!("12:30"));
        assert_eq!(call("pluralize", json!({"value": 1, "one": "1 item", "other": "many"})), json!("1 item"));
        assert_eq!(call("pluralize", json!({"value": 0, "zero": "none", "other": "many"})), json!("none"));
        assert_eq!(call("pluralize", json!({"value": 2, "one": "1 item", "other": "2+"})), json!("2+"));
    }

    #[test]
    fn open_url_needs_activation_and_a_web_url() {
        let call = json!({"@call": "openUrl", "args": {"url": "https://example.com/a"}});
        assert_eq!(run(call.clone(), json!({})).unwrap_err().code, "EXPRESSION_ERROR");
        let effects = RefCell::new(Vec::new());
        let data = json!({});
        let cx = Ctx::new(&data, &[], &[], true, &effects);
        assert_eq!(eval(&call, &cx), Ok(Value::Null));
        assert_eq!(*effects.borrow(), vec![Effect::OpenUrl("https://example.com/a".into())]);
        let bad = json!({"@call": "openUrl", "args": {"url": "javascript:alert(1)"}});
        assert!(eval(&bad, &cx).is_err());
    }

    #[test]
    fn media_urls_follow_the_allowlist() {
        for ok in ["https://a.example/x.png", " http://a.example ", "data:image/png;base64,AAAA", "/img/x.png", "img/x.png"] {
            assert!(is_media_url(ok), "{ok}");
        }
        for bad in ["", "javascript:alert(1)", "file:///etc/passwd", "ftp://x", "https:host", "//evil.example/x", "/\\evil", "ht\ttps://a", "blob:x"] {
            assert!(!is_media_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn dates_parse_and_format() {
        let m = Moment::parse("2026-02-28T23:59:07").unwrap();
        let en = Locale::en_us();
        assert_eq!(m.format_in("yy/M/d h:mm:ss a 'at' HH", &en), "26/2/28 11:59:07 PM at 23");
        assert_eq!(Moment::parse("2026-02-30"), None);
        assert_eq!(Moment::from_millis(0).format_in("yyyy-MM-dd", &en), "1970-01-01");
        assert_eq!(Moment::parse("09:05").unwrap().format_in("HH:mm", &en), "09:05");
        assert_eq!(Moment::parse("2026-01-16T14:30:00+0530").unwrap().offset, Some(19800));
        assert_eq!(Moment::parse("2026-01-16T14:30:00+25:00"), None);
    }

    #[test]
    fn instants_show_on_the_users_clock_in_their_language() {
        let mut dutch = Locale::en_us().with_fixed_offset("Europe/Amsterdam", 3600);
        dutch.months[0] = "januari".into();
        dutch.short_weekdays[5] = "vr".into();
        let instant = Moment::parse("2026-01-16T14:30:00Z").unwrap();
        assert_eq!(format_date(&instant, "EEE d MMMM HH:mm xxx", &dutch), "vr 16 januari 15:30 +01:00");
        // Written with its own offset: still the same instant.
        let written = Moment::parse("2026-01-16T16:30:00+02:00").unwrap();
        assert_eq!(format_date(&written, "HH:mm", &dutch), "15:30");
        // No offset: a wall-clock time that is shown as written.
        let floating = Moment::parse("2026-01-16T14:30").unwrap();
        assert_eq!(format_date(&floating, "HH:mm", &dutch), "14:30");
        // A day boundary moves with the zone.
        let late = Moment::parse("2026-12-31T23:30:00Z").unwrap();
        assert_eq!(format_date(&late, "yyyy-MM-dd HH:mm", &dutch), "2027-01-01 00:30");
        assert_eq!(format_date(&written, "ISO", &dutch), "2026-01-16T14:30:00.000Z");
        assert_eq!(format_date(&Moment::from_millis(0), "HH:mm z", &dutch), "01:00 GMT+1");
    }
}
