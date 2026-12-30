//! Timestamp helpers shared by the client, server and tests.

use chrono::{DateTime, SecondsFormat, Utc};

/// Format as RFC 3339 with fixed microsecond precision in UTC (`...Z`) so that
/// stored timestamps sort lexicographically in SQLite.
pub fn fmt_ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// Parse an RFC 3339 timestamp into UTC; returns `None` for malformed input.
pub fn parse_ts(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Microseconds since the Unix epoch — the ordering key used by projections.
pub fn ts_us(dt: DateTime<Utc>) -> i64 {
    dt.timestamp_micros()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_ordering() {
        let t = parse_ts("2026-12-30T12:00:00Z").unwrap();
        let s = fmt_ts(t);
        assert_eq!(s, "2026-12-30T12:00:00.000000Z");
        assert_eq!(parse_ts(&s), Some(t));
        assert_eq!(ts_us(t), 1_798_632_000_000_000);
        assert!(parse_ts("not a timestamp").is_none());
        // Fixed-width UTC strings sort chronologically.
        let later = parse_ts("2026-12-30T12:00:00.000001Z").unwrap();
        assert!(fmt_ts(later) > s);
    }
}
