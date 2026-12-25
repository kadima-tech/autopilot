use std::time::Duration;

const FIRST: Duration = Duration::from_secs(5);
const LONGEST: Duration = Duration::from_secs(5 * 60);

/// How long to wait after the last of `failed` attempts in a row: twice as long each time, five minutes at most.
pub fn after(failed: u32) -> Duration {
    (FIRST * 2u32.pow(failed.saturating_sub(1).min(8))).min(LONGEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_failure_waits_longer_up_to_five_minutes() {
        assert_eq!([1, 2, 3, 6, 7, 1000].map(|failed| after(failed).as_secs()), [5, 10, 20, 160, 300, 300]);
    }
}
