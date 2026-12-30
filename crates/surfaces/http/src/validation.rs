//! Input validation utilities for HTTP handlers.

use crate::error::HttpError;

/// Validate that a string is a valid identifier (collection name, field name, etc.)
///
/// Identifiers must:
/// - Start with a letter or underscore
/// - Contain only letters, digits, and underscores
/// - Not be empty
pub fn validate_identifier(name: &str) -> crate::Result<()> {
    if name.is_empty() {
        return Err(HttpError::BadRequest(
            "identifier cannot be empty".to_string(),
        ));
    }

    let valid = name.chars().enumerate().all(|(i, c)| {
        if i == 0 {
            c.is_ascii_alphabetic() || c == '_'
        } else {
            c.is_ascii_alphanumeric() || c == '_'
        }
    });

    if !valid {
        return Err(HttpError::BadRequest(format!(
            "'{}' is not a valid identifier (must match [A-Za-z_][A-Za-z0-9_]*)",
            name
        )));
    }

    Ok(())
}

/// Validate a collection name.
pub fn validate_collection_name(name: &str) -> crate::Result<()> {
    validate_identifier(name).map_err(|_| {
        HttpError::BadRequest(format!(
            "invalid collection name '{}': must match [A-Za-z_][A-Za-z0-9_]*",
            name
        ))
    })
}

/// Parse an optional request-body timeout expressed as a Go duration string.
///
/// Go's doc-sync handler reads `timeout` from the body and parses it with
/// `time.ParseDuration`, answering a malformed value with 400 rather than
/// falling back to a default (`http/handler_p2p.go:272-280`). An absent or
/// empty value means the caller set no deadline.
///
/// The shared parser checks the signed range before HTTP applies its deadline policy.
pub fn parse_timeout(timeout: Option<&str>) -> crate::Result<Option<std::time::Duration>> {
    let Some(raw) = timeout.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };

    let nanos = defra_core::duration::parse_go_duration(raw)
        .map_err(|_| HttpError::BadRequest(format!("time: invalid duration {raw:?}")))?;
    // Go's HTTP handler gives a negative timeout an already-expired deadline.
    Ok(Some(std::time::Duration::from_nanos(nanos.max(0) as u64)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_identifier_valid() {
        assert!(validate_identifier("Users").is_ok());
        assert!(validate_identifier("_private").is_ok());
        assert!(validate_identifier("User123").is_ok());
        assert!(validate_identifier("_").is_ok());
        assert!(validate_identifier("A").is_ok());
        assert!(validate_identifier("_1").is_ok());
    }

    #[test]
    fn test_validate_identifier_invalid() {
        assert!(validate_identifier("").is_err());
        assert!(validate_identifier("123Users").is_err());
        assert!(validate_identifier("User-Name").is_err());
        assert!(validate_identifier("User Name").is_err());
    }

    #[test]
    fn test_validate_identifier_unicode() {
        // Unicode characters should be rejected
        assert!(validate_identifier("Usuários").is_err());
        assert!(validate_identifier("用户").is_err());
        assert!(validate_identifier("Users日本").is_err());
        assert!(validate_identifier("Пользователи").is_err());
    }

    #[test]
    fn test_validate_identifier_control_chars() {
        // Control characters should be rejected
        assert!(validate_identifier("Users\0").is_err()); // null byte
        assert!(validate_identifier("Users\n").is_err()); // newline
        assert!(validate_identifier("Users\t").is_err()); // tab
        assert!(validate_identifier("Users\r").is_err()); // carriage return
    }

    #[test]
    fn test_validate_identifier_special_chars() {
        // Special characters should be rejected
        assert!(validate_identifier("Users!").is_err());
        assert!(validate_identifier("Users@").is_err());
        assert!(validate_identifier("Users#").is_err());
        assert!(validate_identifier("Users$").is_err());
        assert!(validate_identifier("Users%").is_err());
        assert!(validate_identifier("Users.field").is_err());
        assert!(validate_identifier("Users/path").is_err());
        assert!(validate_identifier("Users;DROP").is_err());
        assert!(validate_identifier("Users'--").is_err());
        assert!(validate_identifier("Users\"quote").is_err());
    }

    #[test]
    fn test_validate_identifier_long_name() {
        // Very long identifier should still be valid if it meets the pattern
        let long_name = "a".repeat(1000);
        assert!(validate_identifier(&long_name).is_ok());
    }

    #[test]
    fn test_validate_collection_name_valid() {
        assert!(validate_collection_name("Users").is_ok());
        assert!(validate_collection_name("_private").is_ok());
        assert!(validate_collection_name("Collection123").is_ok());
    }

    #[test]
    fn test_validate_collection_name_invalid() {
        assert!(validate_collection_name("").is_err());
        assert!(validate_collection_name("123Collection").is_err());
        assert!(validate_collection_name("User-Name").is_err());
    }

    use std::time::Duration;

    #[test]
    fn timeout_absent_or_empty_means_no_deadline() {
        assert_eq!(parse_timeout(None).unwrap(), None);
        assert_eq!(parse_timeout(Some("")).unwrap(), None);
        assert_eq!(parse_timeout(Some("   ")).unwrap(), None);
    }

    #[test]
    fn timeout_accepts_the_forms_go_emits() {
        // `time.Duration.String()`, which is what Go's client sends.
        assert_eq!(
            parse_timeout(Some("5s")).unwrap(),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            parse_timeout(Some("1m30s")).unwrap(),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            parse_timeout(Some("500ms")).unwrap(),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            parse_timeout(Some("1.5s")).unwrap(),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(
            parse_timeout(Some("2h45m0s")).unwrap(),
            Some(Duration::from_secs(9900))
        );
        assert_eq!(parse_timeout(Some("0")).unwrap(), Some(Duration::ZERO));
        assert_eq!(
            parse_timeout(Some("100µs")).unwrap(),
            Some(Duration::from_micros(100))
        );
    }

    /// Go's `time.ParseDuration` requires a unit on everything but `0`, so a
    /// bare number is a 400 rather than a silent "seconds" reading.
    #[test]
    fn timeout_rejects_what_go_rejects() {
        for rejected in ["5", "abc", "5x", "s", "1m2", "-", "."] {
            assert!(
                parse_timeout(Some(rejected)).is_err(),
                "{rejected:?} should be rejected"
            );
        }
    }

    /// Go builds an already-expired context from a negative timeout; an
    /// immediate give-up is the same observable behaviour.
    #[test]
    fn timeout_treats_negative_as_already_expired() {
        assert_eq!(parse_timeout(Some("-5s")).unwrap(), Some(Duration::ZERO));
    }

    /// Go's `time.ParseDuration` errors on anything past `int64` nanoseconds
    /// instead of clamping, so these are 400s. The `f64` accumulator this
    /// replaced turned them into ~584-year deadlines, and a 584-year deadline
    /// on the pubsub path is a request that never returns.
    #[test]
    fn timeout_rejects_durations_go_cannot_represent() {
        for rejected in [
            "9999999h",
            "9223372036854775808ns",
            "2562047h47m16.854775808s",
            "-9999999h",
        ] {
            assert!(
                parse_timeout(Some(rejected)).is_err(),
                "{rejected:?} overflows Go's int64 nanoseconds and must be a 400"
            );
        }
    }

    /// The one input where we knowingly disagree with Go. Go accumulates in a
    /// wrapping `uint64`, so these two terms sum to exactly `1<<64`, wrap to
    /// zero, and parse as `0s` — verified against go1.26.5. Reproducing that
    /// would turn a duration far past the maximum into "give up immediately",
    /// so we reject it instead.
    #[test]
    fn timeout_rejects_the_pair_go_wraps_to_zero() {
        assert!(parse_timeout(Some("9223372036854775808ns9223372036854775808ns")).is_err());
    }

    /// `time.Duration`'s exact maximum, in the form `Duration.String()` emits.
    /// Doubles as the precision guard: an `f64` accumulator rounds this up by
    /// one nanosecond, off the boundary it is meant to sit exactly on.
    #[test]
    fn timeout_accepts_gos_maximum_exactly() {
        assert_eq!(
            parse_timeout(Some("2562047h47m16.854775807s")).unwrap(),
            Some(Duration::from_nanos(9_223_372_036_854_775_807)),
        );
    }
}
