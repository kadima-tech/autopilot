//! What the input components do with what the user does: pure rules the
//! view calls, so they are tested without a window.

use super::functions::{self, Moment};
use serde_json::{json, Value};

/// The slider value at `fraction` (0 to 1) along its track, snapped to
/// `steps` equal divisions when the component asks for them.
pub fn slider_value(min: f64, max: f64, steps: Option<i64>, fraction: f64) -> f64 {
    let fraction = fraction.clamp(0.0, 1.0);
    let span = max - min;
    let raw = match steps {
        Some(steps) if steps > 0 => (fraction * steps as f64).round() / steps as f64,
        _ => fraction,
    };
    let value = min + raw * span;
    // Keep decimals tidy: 0.30000000000000004 reads as 0.3.
    (value * 1e9).round() / 1e9
}

/// Where `value` sits along the track, 0 to 1.
pub fn slider_fraction(min: f64, max: f64, value: f64) -> f64 {
    if max <= min {
        0.0
    } else {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    }
}

/// A number as JSON: an integer when it is one.
pub fn number_json(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// The selection after the user toggles `value`: one option at a time for
/// `mutuallyExclusive`, a set for `multipleSelection`.
pub fn toggle_choice(selected: &[String], value: &str, multiple: bool) -> Vec<String> {
    if !multiple {
        return vec![value.to_owned()];
    }
    if selected.iter().any(|s| s == value) {
        selected.iter().filter(|s| *s != value).cloned().collect()
    } else {
        let mut next = selected.to_vec();
        next.push(value.to_owned());
        next
    }
}

/// The options a `filterable` picker shows: a case-insensitive substring
/// match on the labels. Returns indices into `options`.
pub fn filter_options(options: &[(String, String)], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    options
        .iter()
        .enumerate()
        .filter(|(_, (label, _))| query.is_empty() || label.to_lowercase().contains(&query))
        .map(|(ix, _)| ix)
        .collect()
}

/// What to type into a `DateTimeInput`, as a hint.
pub fn datetime_hint(date: bool, time: bool) -> &'static str {
    match (date, time) {
        (true, true) => "YYYY-MM-DD HH:MM",
        (false, true) => "HH:MM",
        _ => "YYYY-MM-DD",
    }
}

/// The ISO 8601 string for what the user typed, or why it is not valid yet.
/// The date picker and the time picker each write their own part: a date
/// alone is `YYYY-MM-DD`, a time alone `HH:MM:SS`, both `YYYY-MM-DDTHH:MM:SS`.
pub fn datetime_iso(text: &str, date: bool, time: bool) -> Result<String, String> {
    let text = text.trim();
    let moment = Moment::parse(text).ok_or_else(|| format!("Use {}", datetime_hint(date, time)))?;
    if date && time && !text.contains([' ', 'T']) {
        return Err(format!("Use {}", datetime_hint(date, time)));
    }
    Ok(datetime_value(&moment, date, time))
}

/// The ISO 8601 value of a `DateTimeInput` showing `moment`'s fields.
pub fn datetime_value(moment: &Moment, date: bool, time: bool) -> String {
    let day = format!("{:04}-{:02}-{:02}", moment.year, moment.month, moment.day);
    let clock = format!("{:02}:{:02}:{:02}", moment.hour, moment.minute, moment.second);
    match (date, time) {
        (true, true) => format!("{day}T{clock}"),
        (false, true) => clock,
        _ => day,
    }
}

/// What the picker starts from: the input's value, else `today` at 09:00.
pub fn datetime_start(iso: &str, today: &Moment) -> Moment {
    Moment::parse(iso).unwrap_or(Moment { hour: 9, ..Moment::date(today.year, today.month, today.day) })
}

/// `moment` with the clock moved by `minutes`, wrapping within its day.
pub fn shift_clock(moment: &Moment, minutes: i64) -> Moment {
    let now = i64::from(moment.hour) * 60 + i64::from(moment.minute);
    let next = (now + minutes).rem_euclid(24 * 60);
    Moment { hour: (next / 60) as u32, minute: (next % 60) as u32, second: 0, ..*moment }
}

/// The month `delta` months from `year`-`month`.
pub fn shift_month(year: i64, month: u32, delta: i64) -> (i64, u32) {
    let index = year * 12 + i64::from(month) - 1 + delta;
    (index.div_euclid(12), (index.rem_euclid(12) + 1) as u32)
}

/// A month as calendar rows of seven days, the week starting on
/// `first_weekday` (0 for Sunday); `None` pads before the 1st and after the
/// last day.
pub fn month_grid(year: i64, month: u32, first_weekday: usize) -> Vec<[Option<u32>; 7]> {
    let lead = (Moment::date(year, month, 1).weekday() + 7 - first_weekday % 7) % 7;
    let days = functions::days_in_month(year, month);
    let cells: Vec<Option<u32>> = std::iter::repeat_n(None, lead).chain((1..=days).map(Some)).collect();
    cells
        .chunks(7)
        .map(|week| std::array::from_fn(|ix| week.get(ix).copied().flatten()))
        .collect()
}

/// Whether day `day` of `year`-`month` can be picked within `min` and `max`.
pub fn day_in_range(year: i64, month: u32, day: u32, min: &str, max: &str) -> bool {
    let key = |m: &Moment| (m.year, m.month, m.day);
    let this = (year, month, day);
    Moment::parse(min).is_none_or(|min| this >= key(&min)) && Moment::parse(max).is_none_or(|max| this <= key(&max))
}

/// How an ISO value reads in the field.
pub fn datetime_display(iso: &str, date: bool, time: bool) -> String {
    let Some(m) = Moment::parse(iso) else {
        return iso.to_owned();
    };
    let day = format!("{:04}-{:02}-{:02}", m.year, m.month, m.day);
    let clock = format!("{:02}:{:02}", m.hour, m.minute);
    match (date, time) {
        (true, true) => format!("{day} {clock}"),
        (false, true) => clock,
        _ => day,
    }
}

/// Whether `iso` is within `min` and `max` (either may be empty).
pub fn datetime_in_range(iso: &str, min: &str, max: &str) -> bool {
    let key = |text: &str| {
        Moment::parse(text).map(|m| (m.year, m.month, m.day, m.hour, m.minute, m.second))
    };
    let Some(value) = key(iso) else {
        return true;
    };
    key(min).is_none_or(|min| value >= min) && key(max).is_none_or(|max| value <= max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliders_snap_to_steps_and_clamp() {
        assert_eq!(slider_value(0.0, 10.0, None, 0.5), 5.0);
        assert_eq!(slider_value(0.0, 10.0, Some(5), 0.31), 4.0);
        assert_eq!(slider_value(0.0, 1.0, None, 3.0), 1.0);
        assert_eq!(slider_value(0.0, 1.0, None, 0.3), 0.3);
        assert_eq!(slider_fraction(10.0, 20.0, 15.0), 0.5);
        assert_eq!(slider_fraction(5.0, 5.0, 5.0), 0.0);
        assert_eq!(number_json(4.0), json!(4));
        assert_eq!(number_json(0.5), json!(0.5));
    }

    #[test]
    fn choices_toggle_by_variant() {
        let one = vec!["a".to_owned()];
        assert_eq!(toggle_choice(&one, "b", false), ["b"]);
        assert_eq!(toggle_choice(&one, "a", false), ["a"]);
        assert_eq!(toggle_choice(&one, "b", true), ["a", "b"]);
        assert_eq!(toggle_choice(&one, "a", true), Vec::<String>::new());
    }

    #[test]
    fn filtering_matches_labels_case_insensitively() {
        let options = vec![("Apple pie".to_owned(), "a".to_owned()), ("Banana".to_owned(), "b".to_owned())];
        assert_eq!(filter_options(&options, "PIE"), [0]);
        assert_eq!(filter_options(&options, ""), [0, 1]);
        assert!(filter_options(&options, "zzz").is_empty());
    }

    #[test]
    fn date_time_values_are_iso_8601() {
        assert_eq!(datetime_iso("2026-01-16", true, false).as_deref(), Ok("2026-01-16"));
        assert_eq!(datetime_iso("2026-01-16 14:30", true, true).as_deref(), Ok("2026-01-16T14:30:00"));
        assert_eq!(datetime_iso("14:30", false, true).as_deref(), Ok("14:30:00"));
        assert!(datetime_iso("2026-01-16", true, true).is_err());
        assert!(datetime_iso("16/01/2026", true, false).is_err());
        assert_eq!(datetime_display("2026-01-16T14:30:00", true, true), "2026-01-16 14:30");
        assert_eq!(datetime_display("garbage", true, false), "garbage");
        assert!(datetime_in_range("2026-01-16", "2026-01-01", "2026-12-31"));
        assert!(!datetime_in_range("2027-01-16", "", "2026-12-31"));
        assert!(datetime_in_range("anything", "2026-01-01", ""));
    }

    #[test]
    fn the_picker_moves_through_months_and_clocks() {
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_month(2026, 3, 14), (2027, 5));
        // January 2026 starts on a Thursday.
        let sunday_first = month_grid(2026, 1, 0);
        assert_eq!(sunday_first[0], [None, None, None, None, Some(1), Some(2), Some(3)]);
        assert_eq!(sunday_first.len(), 5);
        assert_eq!(sunday_first[4], [Some(25), Some(26), Some(27), Some(28), Some(29), Some(30), Some(31)]);
        let monday_first = month_grid(2026, 1, 1);
        assert_eq!(monday_first[0][3], Some(1));
        assert_eq!(month_grid(2026, 2, 0).iter().flatten().flatten().count(), 28);
        let today = Moment::date(2026, 1, 16);
        let start = datetime_start("", &today);
        assert_eq!(datetime_value(&start, true, true), "2026-01-16T09:00:00");
        assert_eq!(datetime_value(&shift_clock(&start, -10 * 60), true, true), "2026-01-16T23:00:00");
        assert_eq!(datetime_value(&shift_clock(&datetime_start("08:59:30", &today), 1), false, true), "09:00:00");
        assert!(day_in_range(2026, 1, 16, "2026-01-16", "2026-01-16T12:00"));
        assert!(!day_in_range(2026, 1, 15, "2026-01-16", ""));
    }
}
