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
    // A Jiff timestamp also accepts forms such as date-only offsets,
    // omitted seconds and timezone annotations. Receipts require second
    // precision and a complete RFC 3339 offset.
    let bytes = value.as_bytes();
    let has_date_time = matches!(
        bytes,
        [
            _,
            _,
            _,
            _,
            b'-',
            _,
            _,
            b'-',
            _,
            _,
            b'T' | b't' | b' ',
            _,
            _,
            b':',
            _,
            _,
            b':',
            _,
            _,
            ..
        ]
    );
    let tail = bytes.get(19..).unwrap_or_default();
    let offset = if let [b'.', fraction @ ..] = tail {
        let digits = fraction
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 {
            return Err("RFC 3339 fractional seconds require digits".into());
        }
        &fraction[digits..]
    } else {
        tail
    };
    let has_offset = matches!(
        offset,
        [b'Z' | b'z']
            | [
                b'+' | b'-',
                b'0'..=b'9',
                b'0'..=b'9',
                b':',
                b'0'..=b'9',
                b'0'..=b'9'
            ]
    );
    if !has_date_time || !has_offset {
        return Err("Expected an RFC 3339 timestamp with seconds and offset".into());
    }
    value
        .parse::<Timestamp>()
        .map_err(|error| error.to_string())
}

pub fn normalize_rfc3339_utc(value: &str) -> Option<String> {
    let timestamp = parse_rfc3339(value).ok()?;
    let mut utc = format_rfc3339_utc(timestamp);
    // Jiff maps a leap second to the preceding second. Keep the leap second
    // in MCP resource annotations whose wire representation already used it.
    if value.as_bytes().get(17..19) == Some(b"60") {
        utc.replace_range(17..19, "60");
    }
    Some(utc)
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
        ] {
            assert_eq!(normalize_rfc3339_utc(input).as_deref(), Some(expected));
        }
        for invalid in [
            "2026-06-29T03:00Z",
            "2026-06-29T03:00:00",
            "2026-06-29T03:00:00+00",
            "2026-06-29T03:00:00Z[UTC]",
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
    fn unix_values_round_down_before_the_epoch() {
        let instant = parse_rfc3339("1969-12-31T23:59:59.999999999Z").unwrap();
        assert_eq!(unix_seconds(instant), -1);
        assert_eq!(unix_millis(instant), -1);
    }
}
