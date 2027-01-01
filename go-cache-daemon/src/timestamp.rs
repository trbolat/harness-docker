//! Wall-clock times: Unix nanoseconds inside, RFC 3339 on the wire.

use std::time::{SystemTime, UNIX_EPOCH};

const NANOS_PER_SECOND: i64 = 1_000_000_000;

pub fn now_unix_nanos() -> i64 {
    // A clock before 1970 or after 2262 is a broken machine.
    let since = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock before 1970");
    i64::try_from(since.as_nanos()).expect("clock past 2262")
}

/// Go's RFC3339Nano, in UTC: the standard library knows no time zones.
pub fn rfc3339_nano(unix_nanos: i64) -> String {
    let seconds = unix_nanos.div_euclid(NANOS_PER_SECOND);
    let nanos = unix_nanos.rem_euclid(NANOS_PER_SECOND);
    let (year, month, day) = civil_date(seconds.div_euclid(86_400));
    let clock = seconds.rem_euclid(86_400);
    let mut text =
        format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", clock / 3600, clock / 60 % 60, clock % 60);
    if nanos != 0 {
        let fraction = format!("{nanos:09}");
        text.push('.');
        text.push_str(fraction.trim_end_matches('0'));
    }
    text.push('Z');
    text
}

/// Reads an RFC 3339 time: `YYYY-MM-DDTHH:MM:SS`, an optional fraction of one
/// to nine digits, then `Z` or `±HH:MM`. Uppercase only, no leap second.
pub fn parse_rfc3339(text: &str) -> Result<i64, String> {
    let invalid = || format!("invalid RFC 3339 time {text:?}");
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return Err(invalid());
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' || bytes[13] != b':' || bytes[16] != b':' {
        return Err(invalid());
    }
    let digits = |range: std::ops::Range<usize>| -> Result<i64, String> {
        let mut value = 0i64;
        for &byte in &bytes[range] {
            if !byte.is_ascii_digit() {
                return Err(invalid());
            }
            value = value * 10 + i64::from(byte - b'0');
        }
        Ok(value)
    };
    let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (hour, minute, second) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
    if !(1..=12).contains(&month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return Err(invalid());
    }
    let days = civil_days(year, month, day);
    if civil_date(days) != (year, month, day) {
        return Err(invalid());
    }
    let mut rest = &bytes[19..];
    let mut nanos = 0i64;
    if rest.first() == Some(&b'.') {
        rest = &rest[1..];
        let count = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if count == 0 || count > 9 {
            return Err(invalid());
        }
        for &byte in &rest[..count] {
            nanos = nanos * 10 + i64::from(byte - b'0');
        }
        for _ in count..9 {
            nanos *= 10;
        }
        rest = &rest[count..];
    }
    let offset_seconds = match rest {
        b"Z" => 0,
        [sign, h1, h2, b':', m1, m2] if matches!(sign, b'+' | b'-') => {
            if !h1.is_ascii_digit() || !h2.is_ascii_digit() || !m1.is_ascii_digit() || !m2.is_ascii_digit() {
                return Err(invalid());
            }
            let hours = i64::from(h1 - b'0') * 10 + i64::from(h2 - b'0');
            let minutes = i64::from(m1 - b'0') * 10 + i64::from(m2 - b'0');
            if hours > 23 || minutes > 59 {
                return Err(invalid());
            }
            let seconds = hours * 3600 + minutes * 60;
            if *sign == b'+' { seconds } else { -seconds }
        }
        _ => return Err(invalid()),
    };
    let seconds = days
        .checked_mul(86_400)
        .and_then(|s| s.checked_add(hour * 3600 + minute * 60 + second))
        .and_then(|s| s.checked_sub(offset_seconds))
        .ok_or_else(invalid)?;
    seconds.checked_mul(NANOS_PER_SECOND).and_then(|n| n.checked_add(nanos)).ok_or_else(invalid)
}

/// The day counted from 1970-01-01 of a Gregorian date (Howard Hinnant's
/// days_from_civil).
fn civil_days(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The Gregorian date of a day counted from 1970-01-01 (Howard Hinnant's
/// civil_from_days).
fn civil_date(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Printed by Go's time.RFC3339Nano in UTC.
    #[test]
    fn matches_go() {
        for (nanos, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (1, "1970-01-01T00:00:00.000000001Z"),
            (951_782_400_000_000_000, "2000-02-29T00:00:00Z"),
            (1_798_761_599_999_999_999, "2026-12-31T23:59:59.999999999Z"),
            (1_798_765_432_100_000_000, "2027-01-01T01:03:52.1Z"),
            (4_102_444_800_000_000_001, "2100-01-01T00:00:00.000000001Z"),
        ] {
            assert_eq!(rfc3339_nano(nanos), text);
        }
    }

    #[test]
    fn reads_back_rfc3339_as_go_does() {
        for (nanos, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (1, "1970-01-01T00:00:00.000000001Z"),
            (951_782_400_000_000_000, "2000-02-29T00:00:00Z"),
            (1_798_761_599_999_999_999, "2026-12-31T23:59:59.999999999Z"),
            (1_798_765_432_100_000_000, "2027-01-01T01:03:52.1Z"),
            (4_102_444_800_000_000_001, "2100-01-01T00:00:00.000000001Z"),
        ] {
            assert_eq!(parse_rfc3339(text), Ok(nanos), "{text}");
        }
        let new_year = 1_798_761_600_000_000_000;
        assert_eq!(parse_rfc3339("2027-01-01T02:00:00+02:00"), Ok(new_year));
        assert_eq!(parse_rfc3339("2026-12-31T18:30:00-05:30"), Ok(new_year));
        assert_eq!(parse_rfc3339("2027-01-01T02:00:00.123+02:00"), Ok(new_year + 123_000_000));
        for text in [
            "2027-02-30T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2027-01-01T24:00:00Z",
            "2027-01-01T00:00:60Z",
            "2027-01-01t00:00:00Z",
            "2027-01-01T00:00:00",
            "2027-01-01 00:00:00Z",
        ] {
            assert!(parse_rfc3339(text).is_err(), "{text:?}");
        }
    }
}
