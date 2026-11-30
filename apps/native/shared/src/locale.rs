//! The user's locale and time zone, for text the app formats itself (A2UI's
//! `formatDate`, `formatNumber` and `formatCurrency`).
//!
//! The rules here are pure: a [`Locale`] is plain data plus the time zone's
//! UTC offset at an instant. The host detects the system's locale once at
//! start (`autopilot_ui::locale`, from Foundation on macOS) and hands it to
//! [`set`]; until then, and in tests, [`current`] is en-US in UTC.

use std::sync::{Arc, RwLock};

/// The UTC offset, in seconds, of the time zone at a Unix time in seconds.
pub type OffsetAt = Arc<dyn Fn(i64) -> i32 + Send + Sync>;

/// How numbers, money and dates read for the user.
#[derive(Clone)]
pub struct Locale {
    /// A BCP 47 tag, such as `en-US` or `nl-NL`.
    pub id: String,
    pub decimal: String,
    pub group: String,
    /// Where the currency symbol goes: `true` before the number.
    pub currency_first: bool,
    /// Whether a (no-break) space separates the symbol from the number.
    pub currency_spaced: bool,
    pub months: [String; 12],
    pub short_months: [String; 12],
    pub weekdays: [String; 7],
    pub short_weekdays: [String; 7],
    pub am: String,
    pub pm: String,
    /// The day a calendar week starts on: 0 for Sunday, 1 for Monday.
    pub first_weekday: usize,
    /// The time zone's name, such as `Europe/Amsterdam`.
    pub zone: String,
    pub offset_at: OffsetAt,
}

impl std::fmt::Debug for Locale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Locale")
            .field("id", &self.id)
            .field("zone", &self.zone)
            .finish_non_exhaustive()
    }
}

fn strings<const N: usize>(items: [&str; N]) -> [String; N] {
    items.map(str::to_owned)
}

impl Locale {
    /// en-US in UTC: what formatting uses until the host sets the system's.
    pub fn en_us() -> Self {
        Self {
            id: "en-US".into(),
            decimal: ".".into(),
            group: ",".into(),
            currency_first: true,
            currency_spaced: false,
            months: strings([
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ]),
            short_months: strings([
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ]),
            weekdays: strings([
                "Sunday",
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
            ]),
            short_weekdays: strings(["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]),
            am: "AM".into(),
            pm: "PM".into(),
            first_weekday: 0,
            zone: "UTC".into(),
            offset_at: Arc::new(|_| 0),
        }
    }

    /// This locale in a time zone with a fixed `offset` (seconds east of UTC).
    pub fn with_fixed_offset(mut self, zone: &str, offset: i32) -> Self {
        self.zone = zone.to_owned();
        self.offset_at = Arc::new(move |_| offset);
        self
    }

    /// Read a currency pattern such as `¤#,##0.00` or `#,##0.00 ¤` (CLDR,
    /// `NSNumberFormatter.positiveFormat`) into [`Self::currency_first`] and
    /// [`Self::currency_spaced`].
    pub fn with_currency_pattern(mut self, pattern: &str) -> Self {
        let (Some(symbol), Some(digit)) = (pattern.find('¤'), pattern.find(['#', '0'])) else {
            return self;
        };
        self.currency_first = symbol < digit;
        let between = if self.currency_first {
            &pattern[symbol + '¤'.len_utf8()..digit]
        } else {
            let last = pattern.rfind(['#', '0']).unwrap_or(digit);
            &pattern[last + 1..symbol]
        };
        self.currency_spaced = between.chars().any(char::is_whitespace);
        self
    }

    /// A number's digits with this locale's separators. `decimals` forces
    /// the fraction digits; without it, up to `max_fraction` digits with
    /// trailing zeros dropped. Groups are of three digits.
    pub fn number(
        &self,
        value: f64,
        decimals: Option<f64>,
        grouping: bool,
        max_fraction: usize,
    ) -> String {
        if !value.is_finite() {
            return value.to_string();
        }
        let forced = decimals.map(|d| d.clamp(0.0, 20.0) as usize);
        let mut fixed = format!("{:.*}", forced.unwrap_or(max_fraction), value.abs());
        if forced.is_none() && fixed.contains('.') {
            fixed = fixed.trim_end_matches('0').trim_end_matches('.').to_owned();
        }
        let (whole, fraction) = fixed
            .split_once('.')
            .map_or((fixed.as_str(), None), |(w, f)| (w, Some(f)));
        let mut out = String::new();
        if value < 0.0 && fixed.chars().any(|c| c.is_ascii_digit() && c != '0') {
            out.push('-');
        }
        for (i, c) in whole.chars().enumerate() {
            if grouping && i > 0 && (whole.len() - i) % 3 == 0 {
                out.push_str(&self.group);
            }
            out.push(c);
        }
        if let Some(fraction) = fraction {
            out.push_str(&self.decimal);
            out.push_str(fraction);
        }
        out
    }

    /// An amount of money in ISO 4217 currency `code`.
    pub fn currency(&self, value: f64, code: &str, decimals: f64, grouping: bool) -> String {
        let body = self.number(value.abs(), Some(decimals), grouping, 2);
        let negative = value < 0.0 && body.chars().any(|c| c.is_ascii_digit() && c != '0');
        let sign = if negative { "-" } else { "" };
        let (symbol, spaced) = match currency_symbol(code) {
            Some(symbol) => (symbol, self.currency_spaced),
            // A bare code always stands apart from the digits.
            None => (code, true),
        };
        let gap = if spaced { "\u{a0}" } else { "" };
        if self.currency_first {
            format!("{sign}{symbol}{gap}{body}")
        } else {
            format!("{sign}{body}{gap}{symbol}")
        }
    }
}

/// The digits a currency shows by default (ISO 4217 minor units).
pub fn currency_decimals(code: &str) -> f64 {
    match code {
        "JPY" | "KRW" | "VND" | "CLP" | "ISK" | "UGX" | "PYG" => 0.0,
        "BHD" | "KWD" | "OMR" | "JOD" | "TND" => 3.0,
        _ => 2.0,
    }
}

fn currency_symbol(code: &str) -> Option<&'static str> {
    Some(match code {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        "CNY" => "CN¥",
        "INR" => "₹",
        "KRW" => "₩",
        "CAD" => "CA$",
        "AUD" => "A$",
        "NZD" => "NZ$",
        "HKD" => "HK$",
        "MXN" => "MX$",
        "BRL" => "R$",
        "ILS" => "₪",
        "VND" => "₫",
        "TWD" => "NT$",
        "PHP" => "₱",
        "NGN" => "₦",
        "UAH" => "₴",
        "TRY" => "₺",
        _ => return None,
    })
}

static CURRENT: RwLock<Option<Arc<Locale>>> = RwLock::new(None);

/// Use `locale` for formatting from now on.
pub fn set(locale: Locale) {
    if let Ok(mut current) = CURRENT.write() {
        *current = Some(Arc::new(locale));
    }
}

/// The locale formatting uses: the one [`set`] last, else en-US in UTC.
pub fn current() -> Arc<Locale> {
    CURRENT
        .read()
        .ok()
        .and_then(|current| current.clone())
        .unwrap_or_else(|| Arc::new(Locale::en_us()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dutch() -> Locale {
        Locale {
            id: "nl-NL".into(),
            decimal: ",".into(),
            group: ".".into(),
            ..Locale::en_us()
        }
        .with_currency_pattern("¤ #,##0.00;¤ -#,##0.00")
    }

    #[test]
    fn numbers_use_the_locale_separators() {
        let en = Locale::en_us();
        assert_eq!(en.number(1234567.891, Some(1.0), true, 3), "1,234,567.9");
        assert_eq!(en.number(1234.5, None, false, 3), "1234.5");
        assert_eq!(en.number(-0.0001, Some(2.0), true, 3), "0.00");
        assert_eq!(
            dutch().number(1234567.891, Some(2.0), true, 3),
            "1.234.567,89"
        );
    }

    #[test]
    fn currency_follows_the_locale_pattern() {
        let en = Locale::en_us();
        assert_eq!(en.currency(1234.5, "USD", 2.0, true), "$1,234.50");
        assert_eq!(en.currency(-3.0, "EUR", 2.0, true), "-€3.00");
        assert_eq!(en.currency(5.0, "CHF", 2.0, true), "CHF\u{a0}5.00");
        assert_eq!(
            dutch().currency(1234.5, "EUR", 2.0, true),
            "€\u{a0}1.234,50"
        );
        let german = Locale {
            decimal: ",".into(),
            group: ".".into(),
            ..Locale::en_us()
        }
        .with_currency_pattern("#,##0.00\u{a0}¤");
        assert_eq!(german.currency(1234.5, "EUR", 2.0, true), "1.234,50\u{a0}€");
        assert_eq!(currency_decimals("JPY"), 0.0);
    }

    #[test]
    fn the_default_is_en_us_in_utc() {
        let locale = Locale::en_us();
        assert_eq!((locale.offset_at)(1_700_000_000), 0);
        let cet = locale.with_fixed_offset("Europe/Amsterdam", 3600);
        assert_eq!((cet.offset_at)(0), 3600);
    }
}
