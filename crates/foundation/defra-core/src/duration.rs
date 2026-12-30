//! Go duration strings on the HTTP and C sync interfaces.

/// Why a duration failed to parse, without copying its input.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum DurationError<'a> {
    #[error("time: invalid duration")]
    Invalid,
    #[error("time: missing unit in duration")]
    MissingUnit,
    #[error("time: unknown unit \"{0}\" in duration")]
    UnknownUnit(&'a str),
}

/// The magnitude of the most negative Go duration, one more than i64::MAX.
const MAX_DURATION_NANOS: u64 = 1 << 63;

/// Parse a signed `time.ParseDuration` input in nanoseconds. Fractional parts
/// contribute whole nanoseconds per component, never across unit boundaries.
/// Reject sums that wrap an unsigned accumulator instead of returning zero.
pub fn parse_go_duration(value: &str) -> Result<i64, DurationError<'_>> {
    let (negative, mut rest) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };

    if rest == "0" {
        return Ok(0);
    }
    if rest.is_empty() {
        return Err(DurationError::Invalid);
    }

    let mut total: u64 = 0;
    while !rest.is_empty() {
        let leading = rest.as_bytes()[0];
        if leading != b'.' && !leading.is_ascii_digit() {
            return Err(DurationError::Invalid);
        }

        let before_int = rest.len();
        let (mut amount, remainder) = leading_int(rest).ok_or(DurationError::Invalid)?;
        rest = remainder;
        let had_int = rest.len() != before_int;

        let mut fraction = 0_u64;
        let mut scale = 1.0_f64;
        let mut had_fraction = false;
        if let Some(after_point) = rest.strip_prefix('.') {
            let before_fraction = after_point.len();
            let (parsed, parsed_scale, remainder) = leading_fraction(after_point);
            fraction = parsed;
            scale = parsed_scale;
            rest = remainder;
            had_fraction = rest.len() != before_fraction;
        }
        if !had_int && !had_fraction {
            return Err(DurationError::Invalid);
        }

        let unit_end = rest
            .find(|c: char| c == '.' || c.is_ascii_digit())
            .unwrap_or(rest.len());
        if unit_end == 0 {
            return Err(DurationError::MissingUnit);
        }
        let name = &rest[..unit_end];
        let unit = unit_nanos(name).ok_or(DurationError::UnknownUnit(name))?;
        rest = &rest[unit_end..];

        if amount > MAX_DURATION_NANOS / unit {
            return Err(DurationError::Invalid);
        }
        amount *= unit;
        if fraction > 0 {
            // `f64` is what Go uses here too, and is exact enough because the
            // product is bounded by 3.6e12, the nanoseconds in one hour.
            amount += (fraction as f64 * (unit as f64 / scale)) as u64;
            if amount > MAX_DURATION_NANOS {
                return Err(DurationError::Invalid);
            }
        }
        total = total.checked_add(amount).ok_or(DurationError::Invalid)?;
        if total > MAX_DURATION_NANOS {
            return Err(DurationError::Invalid);
        }
    }

    if negative && total == MAX_DURATION_NANOS {
        return Ok(i64::MIN);
    }
    let nanos = i64::try_from(total).map_err(|_| DurationError::Invalid)?;
    Ok(if negative { -nanos } else { nanos })
}

/// Go's `leadingInt`: consume `[0-9]*`, refusing anything that would carry the
/// accumulator past `1<<63`.
fn leading_int(value: &str) -> Option<(u64, &str)> {
    let mut amount: u64 = 0;
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if !byte.is_ascii_digit() {
            break;
        }
        if amount > MAX_DURATION_NANOS / 10 {
            return None;
        }
        amount = amount * 10 + u64::from(byte - b'0');
        if amount > MAX_DURATION_NANOS {
            return None;
        }
        index += 1;
    }
    Some((amount, &value[index..]))
}

/// Go's `leadingFraction`: consume `[0-9]*` after a decimal point, returning
/// the digits and the power of ten they were scaled by. Overflow drops the
/// remaining digits rather than failing, because they cannot change the value
/// at nanosecond resolution — Go does the same.
fn leading_fraction(value: &str) -> (u64, f64, &str) {
    let mut amount: u64 = 0;
    let mut scale = 1.0_f64;
    let mut overflowed = false;
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if !byte.is_ascii_digit() {
            break;
        }
        index += 1;
        if overflowed {
            continue;
        }
        if amount > (MAX_DURATION_NANOS - 1) / 10 {
            overflowed = true;
            continue;
        }
        let next = amount * 10 + u64::from(byte - b'0');
        if next > MAX_DURATION_NANOS {
            overflowed = true;
            continue;
        }
        amount = next;
        scale *= 10.0;
    }
    (amount, scale, &value[index..])
}

/// Go's `unitMap`.
fn unit_nanos(unit: &str) -> Option<u64> {
    match unit {
        "ns" => Some(1),
        "us" | "µs" | "μs" => Some(1_000),
        "ms" => Some(1_000_000),
        "s" => Some(1_000_000_000),
        "m" => Some(60_000_000_000),
        "h" => Some(3_600_000_000_000),
        _ => None,
    }
}
