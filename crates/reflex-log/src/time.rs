//! UTC timestamps in ISO 8601, without a date library.

use std::time::{SystemTime, UNIX_EPOCH};

/// The current time as `YYYY-MM-DDTHH:MM:SS.mmmZ` in UTC.
pub fn now_utc() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
    format_unix(secs, d.subsec_millis())
}

/// Formats seconds since the Unix epoch plus milliseconds as UTC ISO 8601.
pub fn format_unix(secs: i64, millis: u32) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        millis.min(999)
    )
}

/// Converts days since 1970-01-01 to a (year, month, day) civil date.
/// Algorithm from Howard Hinnant's `chrono`-compatible date algorithms.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// True if `ts` looks like a UTC ISO 8601 timestamp:
/// `YYYY-MM-DDTHH:MM:SS`, an optional `.fraction`, then `Z`.
pub fn is_utc_iso8601(ts: &str) -> bool {
    let b = ts.as_bytes();
    if b.len() < 20 || b[b.len() - 1] != b'Z' {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    let shape = digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b'T'
        && digits(11..13)
        && b[13] == b':'
        && digits(14..16)
        && b[16] == b':'
        && digits(17..19);
    if !shape {
        return false;
    }
    let rest = &b[19..b.len() - 1];
    rest.is_empty()
        || (rest.len() >= 2 && rest[0] == b'.' && rest[1..].iter().all(u8::is_ascii_digit))
}

/// The UTC day (`YYYY-MM-DD`) of a timestamp accepted by [`is_utc_iso8601`].
pub fn day_of(ts: &str) -> &str {
    ts.get(..10).unwrap_or(ts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_instants() {
        assert_eq!(format_unix(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_unix(951_782_400, 5), "2000-02-29T00:00:00.005Z");
        assert_eq!(format_unix(1_700_000_000, 123), "2023-11-14T22:13:20.123Z");
        assert_eq!(format_unix(-1, 0), "1969-12-31T23:59:59.000Z");
    }

    #[test]
    fn now_is_valid() {
        assert!(is_utc_iso8601(&now_utc()));
    }

    #[test]
    fn validates_shape() {
        assert!(is_utc_iso8601("2026-12-15T10:00:00Z"));
        assert!(is_utc_iso8601("2026-12-15T10:00:00.5Z"));
        assert!(!is_utc_iso8601("2026-12-15T10:00:00"));
        assert!(!is_utc_iso8601("2026-12-15 10:00:00Z"));
        assert!(!is_utc_iso8601("2026-12-15T10:00:00.Z"));
        assert!(!is_utc_iso8601("2026-12-15T10:00:00+01:00"));
        assert_eq!(day_of("2026-12-15T10:00:00Z"), "2026-12-15");
    }
}
