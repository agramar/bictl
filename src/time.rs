//! Dates and times in UTC, as far as the commands need them.

use crate::query::is_date;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: u64 = 86_400;

/// Seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Days since 1970.
pub fn today() -> i64 {
    (now() / DAY) as i64
}

/// Days since 1970 of a text that starts with a date such as 2026-01-31.
pub fn day(s: &str) -> Option<i64> {
    let s = s.get(..10).filter(|s| is_date(s))?;
    let part = |from: usize, to: usize| s[from..to].parse::<i64>().ok();
    let (y, m, d) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Years that start in March have the leap day at their end.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    Some(365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468)
}

/// Seconds since 1970 as the API writes them, for example 2026-01-31T08:00:00Z.
pub fn utc(seconds: u64) -> String {
    let (days, rest) = (seconds / DAY + 719_468, seconds % DAY);
    // The inverse of `day`: 400 years always have the same number of days.
    let (era, n) = (days / 146_097, days % 146_097);
    let y = (n - n / 1_460 + n / 36_524 - n / 146_096) / 365;
    let n = n - (365 * y + y / 4 - y / 100);
    let m = (5 * n + 2) / 153;
    let d = n - (153 * m + 2) / 5 + 1;
    let (y, m) = if m < 10 { (y, m + 3) } else { (y + 1, m - 9) };
    format!("{:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", era * 400 + y, rest / 3_600, rest / 60 % 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_days() {
        for (text, days) in [
            ("1970-01-01", 0),
            ("2000-02-29", 11_016),
            ("2000-03-01T23:59:59Z", 11_017),
            ("2026-12-23 08:00:00", 20_810),
            ("2100-03-01", 47_541),
        ] {
            assert_eq!(day(text), Some(days), "{text}");
        }
        for text in ["", "23.12.2026", "2026-13-01", "2026-12", "지난주 월요일"] {
            assert_eq!(day(text), None, "{text}");
        }
    }

    #[test]
    fn writes_times() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_798_012_799), "2026-12-23T07:59:59Z");
        for days in 0..60_000 {
            assert_eq!(day(&utc(days * DAY + DAY - 1)), Some(days as i64));
        }
    }
}
