//! RFC3339 parsing that matches Go's `time.Parse`.
//!
//! chrono accepts leap seconds and reports them as a sub-second remainder at or
//! above one second. Go rejects them on both of its paths (`format.go:1162`
//! `60 <= sec`, and `format_rfc3339.go:112` which caps seconds at 59), and its
//! `time.Time` cannot represent one. Accepting a value Go refuses would also
//! alias it onto `:59.999999999` in an index key, so every DateTime entry point
//! parses through here.

use chrono::{DateTime, FixedOffset};

/// One second, in nanoseconds. A remainder at or above this is a leap second.
const NANOS_PER_SECOND: u32 = 1_000_000_000;

/// Whether this instant is a leap second, which Go cannot represent.
pub fn is_leap_second(value: &DateTime<FixedOffset>) -> bool {
    value.timestamp_subsec_nanos() >= NANOS_PER_SECOND
}

/// Parse an RFC3339 timestamp, rejecting what Go rejects.
pub fn parse_rfc3339(value: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .filter(|parsed| !is_leap_second(parsed))
}

/// Parse either RFC3339 or the signed-year UTC spelling produced for instants
/// before year 1. Set values keep numeric instants, but a read value can be
/// passed back as input, so that canonical spelling names the same element.
pub fn parse_rfc3339_or_signed_year_utc(value: &str) -> Option<DateTime<FixedOffset>> {
    parse_rfc3339(value).or_else(|| {
        if !value.starts_with('-') {
            return None;
        }
        let value = value.strip_suffix('Z')?;
        let naive = chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
        let parsed = naive.and_utc().fixed_offset();
        (!is_leap_second(&parsed)).then_some(parsed)
    })
}

/// Whether this string is a timestamp Go would accept.
pub fn is_valid_rfc3339(value: &str) -> bool {
    parse_rfc3339(value).is_some()
}

/// An instant as UTC seconds and nanoseconds. Two spellings of one instant
/// answer the same pair, and a pair reads back as one instant, including the
/// instants a signed year formats (before year 1) that no RFC3339 text holds.
pub fn instant_seconds(value: &DateTime<FixedOffset>) -> (i64, u32) {
    (value.timestamp(), value.timestamp_subsec_nanos())
}

/// The instant `seconds` and `nanoseconds` name in UTC, or `None` when they
/// lie outside the representable range.
pub fn from_instant_seconds(seconds: i64, nanoseconds: u32) -> Option<DateTime<FixedOffset>> {
    let offset = FixedOffset::east_opt(0)?;
    DateTime::from_timestamp(seconds, nanoseconds).map(|instant| instant.with_timezone(&offset))
}
