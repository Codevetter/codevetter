//! Timestamp formats shared by receipts and local calendar boundaries.

use jiff::civil::{Date, Time};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::Timestamp;

pub fn now_rfc3339() -> String {
    format_rfc3339_utc(Timestamp::now())
}

pub fn format_rfc3339_utc(timestamp: Timestamp) -> String {
    // Preserve the existing UTC offset spelling and 0/3/6/9 fractional digits
    // used by stored receipts. Jiff's default Display uses Z and trims zeros.
    let utc = TimeZone::UTC.to_datetime(timestamp);
    let nanos = utc.subsec_nanosecond();
    let prefix = utc.strftime("%Y-%m-%dT%H:%M:%S");
    match nanos {
        0 => format!("{prefix}+00:00"),
        n if n % 1_000_000 == 0 => format!("{prefix}.{:03}+00:00", n / 1_000_000),
        n if n % 1_000 == 0 => format!("{prefix}.{:06}+00:00", n / 1_000),
        n => format!("{prefix}.{n:09}+00:00"),
    }
}

pub fn parse_rfc3339(value: &str) -> Result<Timestamp, String> {
    let parsed = rfc3339_order(value)?;
    Timestamp::new(parsed.seconds, parsed.nanoseconds).map_err(|error| error.to_string())
}

pub fn normalize_rfc3339_utc(value: &str) -> Option<String> {
    let timestamp = parse_rfc3339(value).ok()?;
    let mut utc = format_rfc3339_utc(timestamp);
    // Jiff maps a leap second to the preceding second. Keep the leap second
    // in MCP resource annotations whose wire representation already used it.
    if is_leap_second(value) {
        utc.replace_range(17..19, "60");
    }
    Some(utc)
}

fn is_leap_second(value: &str) -> bool {
    value.as_bytes().get(17..19) == Some(b"60")
}

/// Chronological key that keeps a leap second between its neighboring seconds.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Rfc3339Order {
    seconds: i64,
    leap_second: bool,
    nanoseconds: i32,
}

pub fn rfc3339_order(value: &str) -> Result<Rfc3339Order, String> {
    // Parse the civil time separately from its offset. This retains the full
    // four-digit RFC 3339 range in comparisons, including the upper year.
    let bytes = value.as_bytes();
    let has_date_time = bytes.len() >= 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && matches!(bytes[10], b'T' | b't' | b' ')
        && bytes[13] == b':'
        && bytes[16] == b':';
    if !has_date_time {
        return Err("Expected an RFC 3339 timestamp with seconds and offset".into());
    }
    let tail = &bytes[19..];
    let (offset, civil_end) = if let [b'.', fraction @ ..] = tail {
        let digits = fraction
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 {
            return Err("RFC 3339 fractional seconds require digits".into());
        }
        (&fraction[digits..], 20 + digits.min(9))
    } else {
        (tail, 19)
    };
    let offset_seconds = match offset {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1 @ b'0'..=b'9', h2 @ b'0'..=b'9', b':', m1 @ b'0'..=b'5', m2 @ b'0'..=b'9'] =>
        {
            let hours = (h1 - b'0') * 10 + (h2 - b'0');
            if hours > 23 {
                return Err("RFC 3339 offset hours must be between 00 and 23".into());
            }
            let minutes = (m1 - b'0') * 10 + (m2 - b'0');
            let sign = if *sign == b'-' { -1 } else { 1 };
            sign * (i64::from(hours) * 3600 + i64::from(minutes) * 60)
        }
        _ => return Err("Expected a complete RFC 3339 offset".into()),
    };
    let civil: jiff::civil::DateTime = value
        .get(..civil_end)
        .ok_or("Invalid RFC 3339 civil timestamp")?
        .parse::<jiff::civil::DateTime>()
        .map_err(|error| error.to_string())?;
    let epoch = jiff::civil::date(1970, 1, 1);
    let seconds = civil.date().duration_since(epoch).as_secs()
        + i64::from(civil.hour()) * 3600
        + i64::from(civil.minute()) * 60
        + i64::from(civil.second())
        - offset_seconds;
    Ok(Rfc3339Order {
        seconds,
        leap_second: is_leap_second(value),
        nanoseconds: civil.subsec_nanosecond(),
    })
}

pub fn unix_seconds(timestamp: Timestamp) -> i64 {
    timestamp.as_second() - i64::from(timestamp.subsec_nanosecond() < 0)
}

pub fn unix_millis(timestamp: Timestamp) -> i64 {
    timestamp.as_millisecond() - i64::from(timestamp.subsec_nanosecond() % 1_000_000 < 0)
}

pub fn local_date() -> Date {
    TimeZone::system().to_datetime(Timestamp::now()).date()
}

/// The local midnight expressed as a UTC, second-precision SQL boundary.
pub fn local_day_start_utc(date: Date) -> String {
    day_start_utc(date, &TimeZone::system())
}

fn day_start_utc(date: Date, zone: &TimeZone) -> String {
    let midnight = date.at(0, 0, 0, 0);
    let local = zone.to_ambiguous_timestamp(midnight);
    if !matches!(local.offset(), AmbiguousOffset::Gap { .. }) {
        if let Ok(timestamp) = local.earlier() {
            return TimeZone::UTC
                .to_datetime(timestamp)
                .strftime("%Y-%m-%dT%H:%M:%S")
                .to_string();
        }
    }
    // Preserve the existing fallback when local midnight does not exist.
    format!("{date}T00:00:00")
}

pub fn unambiguous_day_start_rfc3339(date: Date, zone: &TimeZone) -> Option<String> {
    let local = zone.to_ambiguous_zoned_datetime(date.to_datetime(Time::MIN));
    let midnight = local.unambiguous().ok()?;
    Some(midnight.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_times_preserve_utc_and_fractional_format() {
        for (input, expected) in [
            ("2026-06-29T08:30:00+05:30", "2026-06-29T03:00:00+00:00"),
            ("1969-12-31T23:59:59.5Z", "1969-12-31T23:59:59.500+00:00"),
            (
                "2026-06-29T03:00:00.123456Z",
                "2026-06-29T03:00:00.123456+00:00",
            ),
            (
                "2026-06-29T03:00:00.123456789Z",
                "2026-06-29T03:00:00.123456789+00:00",
            ),
            ("2016-12-31T23:59:60Z", "2016-12-31T23:59:60+00:00"),
            (
                "2016-12-31T23:59:59.1234567899Z",
                "2016-12-31T23:59:59.123456789+00:00",
            ),
        ] {
            assert_eq!(normalize_rfc3339_utc(input).as_deref(), Some(expected));
        }
        for invalid in [
            "2026-06-29T03:00Z",
            "2026-06-29T03:00:00",
            "2026-06-29T03:00:00+00",
            "2026-06-29T03:00:00Z[UTC]",
            "2026-06-29T03:00:00-24:00",
        ] {
            assert!(parse_rfc3339(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn local_day_windows_keep_gap_fallback_and_earliest_fold() {
        for (zone, date, expected) in [
            ("Asia/Kolkata", "2026-06-29", "2026-06-28T18:30:00"),
            ("America/Havana", "2026-03-08", "2026-03-08T00:00:00"),
            ("America/Havana", "2026-11-01", "2026-11-01T04:00:00"),
            ("Pacific/Apia", "2011-12-30", "2011-12-30T00:00:00"),
        ] {
            let zone = TimeZone::get(zone).unwrap();
            assert_eq!(day_start_utc(date.parse().unwrap(), &zone), expected);
        }
    }

    #[test]
    fn orders_a_leap_second_between_regular_seconds_and_across_offsets() {
        let before = rfc3339_order("2016-12-31T23:59:59.999Z").unwrap();
        let leap = rfc3339_order("2017-01-01T05:29:60.250+05:30").unwrap();
        let after = rfc3339_order("2017-01-01T00:00:00Z").unwrap();
        assert!(before < leap && leap < after);
        assert!(after < rfc3339_order("9999-12-31T23:59:59Z").unwrap());
        assert_eq!(
            rfc3339_order("2026-06-29T23:59:00+23:59").unwrap(),
            rfc3339_order("2026-06-29T00:00:00Z").unwrap()
        );
        assert_eq!(rfc3339_order("2016-12-31T23:59:60.250Z").unwrap(), leap);
    }

    #[test]
    fn unix_values_round_down_before_the_epoch() {
        let instant = parse_rfc3339("1969-12-31T23:59:59.999999999Z").unwrap();
        assert_eq!(unix_seconds(instant), -1);
        assert_eq!(unix_millis(instant), -1);
    }
}
