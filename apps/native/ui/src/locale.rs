//! The system's locale and time zone, read from Foundation, for
//! [`autopilot_shared::locale`]. Off macOS the shared default (en-US in UTC)
//! stays.

use autopilot_shared::locale::{self, Locale};

/// Read the system's locale and make it the one formatting uses.
pub fn init() {
    if let Some(locale) = system() {
        locale::set(locale);
    }
}

#[cfg(target_os = "macos")]
pub fn system() -> Option<Locale> {
    use objc2_foundation::{
        NSArray, NSCalendar, NSDate, NSDateFormatter, NSLocale, NSNumberFormatter,
        NSNumberFormatterStyle, NSString, NSTimeZone,
    };
    use std::sync::Arc;

    fn names<const N: usize>(list: &NSArray<NSString>, fallback: &[String; N]) -> [String; N] {
        if list.count() != N {
            return fallback.clone();
        }
        std::array::from_fn(|ix| list.objectAtIndex(ix).to_string())
    }

    let current = NSLocale::autoupdatingCurrentLocale();
    let base = Locale::en_us();
    let dates = NSDateFormatter::new();
    dates.setLocale(Some(&current));
    let money = NSNumberFormatter::new();
    money.setLocale(Some(&current));
    money.setNumberStyle(NSNumberFormatterStyle::CurrencyStyle);
    let first_weekday = NSCalendar::currentCalendar()
        .firstWeekday()
        .saturating_sub(1)
        % 7;
    let locale = Locale {
        id: current.localeIdentifier().to_string().replace('_', "-"),
        decimal: current.decimalSeparator().to_string(),
        group: current.groupingSeparator().to_string(),
        months: names(&dates.monthSymbols(), &base.months),
        short_months: names(&dates.shortMonthSymbols(), &base.short_months),
        weekdays: names(&dates.weekdaySymbols(), &base.weekdays),
        short_weekdays: names(&dates.shortWeekdaySymbols(), &base.short_weekdays),
        am: dates.AMSymbol().to_string(),
        pm: dates.PMSymbol().to_string(),
        first_weekday,
        zone: NSTimeZone::localTimeZone().name().to_string(),
        // Asked each time, so daylight saving and a change of zone apply.
        offset_at: Arc::new(|secs| {
            let date = NSDate::dateWithTimeIntervalSince1970(secs as f64);
            NSTimeZone::localTimeZone().secondsFromGMTForDate(&date) as i32
        }),
        ..base
    };
    Some(locale.with_currency_pattern(&money.positiveFormat().to_string()))
}

#[cfg(not(target_os = "macos"))]
pub fn system() -> Option<Locale> {
    None
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn the_system_locale_reads_whole() {
        let locale = super::system().expect("Foundation answers");
        assert!(!locale.id.is_empty());
        assert!(!locale.decimal.is_empty());
        assert!(locale.months.iter().all(|name| !name.is_empty()));
        assert!(locale.first_weekday < 7);
        let offset = (locale.offset_at)(1_768_573_800);
        assert!(offset.abs() <= 14 * 3600, "{offset}");
    }
}
