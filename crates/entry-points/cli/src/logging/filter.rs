//! `RUST_LOG` target/level directive parser backed by `tracing_subscriber::filter::Targets`.

use thiserror::Error;
use tracing::Level;
use tracing_subscriber::filter::{LevelFilter, Targets};

use crate::config::LogLevel;

#[derive(Debug, PartialEq, Eq, Error)]
pub(super) enum FilterParseError {
    #[error("RUST_LOG directive `{directive}` uses span/field filtering, which is not supported")]
    UnsupportedSpanFilter { directive: String },
    #[error("invalid RUST_LOG directive `{directive}`")]
    InvalidDirective { directive: String },
    #[error("invalid log override `{directive}`: expected a target followed by ,level=debug|info|error|fatal")]
    InvalidOverride { directive: String },
}

fn tracing_level(level: LogLevel) -> Level {
    match level {
        LogLevel::Debug => Level::DEBUG,
        LogLevel::Info => Level::INFO,
        LogLevel::Error | LogLevel::Fatal => Level::ERROR,
    }
}

pub(super) fn default_targets(level: LogLevel) -> Targets {
    Targets::new().with_default(tracing_level(level))
}

/// Apply named levels on top of the base filter. `Targets` keeps the longest
/// matching prefix and replaces an earlier directive for the same prefix.
pub(super) fn apply_overrides(
    mut targets: Targets,
    spec: &str,
) -> Result<Targets, FilterParseError> {
    for directive in spec.split(';') {
        if directive.is_empty() {
            continue;
        }
        let invalid = || FilterParseError::InvalidOverride {
            directive: directive.to_owned(),
        };
        let (target, settings) = directive.split_once(',').ok_or_else(invalid)?;
        if !is_valid_target(target) {
            return Err(invalid());
        }
        for setting in settings.split(',') {
            let value = setting.strip_prefix("level=").ok_or_else(invalid)?;
            let level = value.parse::<LogLevel>().map_err(|_| invalid())?;
            targets = targets.with_target(target, tracing_level(level));
        }
    }
    Ok(targets)
}

fn parse_level_filter(raw: &str) -> Option<LevelFilter> {
    // `tracing_core::LevelFilter::from_str` accepts `""` as `ERROR` and
    // `usize::from_str` accepts a leading `+` (e.g. `"+3"` as `INFO`); require
    // an ASCII alphanumeric first byte so only level names and digits `0`..`5`
    // match.
    if !raw
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
    {
        return None;
    }
    raw.parse::<LevelFilter>().ok()
}

fn is_valid_target(target: &str) -> bool {
    let mut chars = target.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let valid_start = first.is_alphanumeric() || matches!(first, '_' | '-' | ':');
    valid_start && chars.all(|c| !c.is_whitespace() && !matches!(c, '[' | ']' | '{' | '}' | '='))
}

fn has_span_syntax(part: &str) -> bool {
    part.contains(['[', ']', '{', '}'])
}

/// Parse a `RUST_LOG`-style comma-separated list of target/level directives.
///
/// Supports bare levels (`info`, `DEBUG`, `off`, `0`..`5`), target-level pairs
/// (`db=debug`, `query::executor=trace`, `db=`), bare target prefixes (`p2p`),
/// and empty comma-separated segments (`""`, `info,`, `,db=debug`).
///
/// Dynamic span and field filter directives (`[span]`, `[{field=val}]`) are
/// intentionally unsupported because `Targets` filters on target and level
/// without pulling `env-filter`'s regex machinery; encountering one returns
/// [`FilterParseError::UnsupportedSpanFilter`] so callers can warn and fall
/// back to the configured CLI log level.
pub(super) fn parse_rust_log(spec: &str) -> Result<Targets, FilterParseError> {
    let mut targets = Targets::new();

    for part in spec.split(',') {
        if part.is_empty() {
            continue;
        }
        if has_span_syntax(part) {
            return Err(FilterParseError::UnsupportedSpanFilter {
                directive: part.to_string(),
            });
        }
        if let Some((target, level_str)) = part.split_once('=') {
            if !is_valid_target(target) {
                return Err(FilterParseError::InvalidDirective {
                    directive: part.to_string(),
                });
            }
            let level = if level_str.is_empty() {
                LevelFilter::TRACE
            } else {
                parse_level_filter(level_str).ok_or_else(|| FilterParseError::InvalidDirective {
                    directive: part.to_string(),
                })?
            };
            targets = targets.with_target(target, level);
        } else if let Some(level) = parse_level_filter(part) {
            targets = targets.with_default(level);
        } else if is_valid_target(part) {
            targets = targets.with_target(part, LevelFilter::TRACE);
        } else {
            return Err(FilterParseError::InvalidDirective {
                directive: part.to_string(),
            });
        }
    }

    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_maps_all_cli_log_levels() {
        for (cli_level, expected) in [
            (LogLevel::Debug, LevelFilter::DEBUG),
            (LogLevel::Info, LevelFilter::INFO),
            (LogLevel::Error, LevelFilter::ERROR),
            (LogLevel::Fatal, LevelFilter::ERROR),
        ] {
            let filter = default_targets(cli_level);
            assert_eq!(filter.default_level(), Some(expected));
        }

        let info = default_targets(LogLevel::Info);
        assert!(info.would_enable("db::merge", &Level::INFO));
        assert!(!info.would_enable("db::merge", &Level::DEBUG));
    }

    #[test]
    fn parses_bare_levels_case_insensitively_and_numerically() {
        for (spec, expected) in [
            ("off", LevelFilter::OFF),
            ("OFF", LevelFilter::OFF),
            ("error", LevelFilter::ERROR),
            ("WARN", LevelFilter::WARN),
            ("Info", LevelFilter::INFO),
            ("dEbUg", LevelFilter::DEBUG),
            ("trace", LevelFilter::TRACE),
            ("0", LevelFilter::OFF),
            ("1", LevelFilter::ERROR),
            ("2", LevelFilter::WARN),
            ("3", LevelFilter::INFO),
            ("4", LevelFilter::DEBUG),
            ("5", LevelFilter::TRACE),
        ] {
            let filter = parse_rust_log(spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
            assert_eq!(filter.default_level(), Some(expected), "spec={spec}");
        }

        let off = parse_rust_log("off").unwrap();
        assert!(!off.would_enable("db", &Level::ERROR));
    }

    #[test]
    fn parses_target_prefixes_specificity_and_custom_targets() {
        let filter = parse_rust_log(
            "info,db=debug,db::merge=off,defradb.transaction_phase=trace,my-crate=warn,foo@bar=debug",
        )
        .unwrap();

        assert_eq!(filter.default_level(), Some(LevelFilter::INFO));
        assert!(filter.would_enable("other", &Level::INFO));
        assert!(!filter.would_enable("other", &Level::DEBUG));

        assert!(filter.would_enable("db", &Level::DEBUG));
        assert!(filter.would_enable("db::query", &Level::DEBUG));
        assert!(!filter.would_enable("db::query", &Level::TRACE));

        assert!(!filter.would_enable("db::merge", &Level::ERROR));
        assert!(!filter.would_enable("db::merge::apply", &Level::ERROR));

        assert!(filter.would_enable("defradb.transaction_phase", &Level::TRACE));
        assert!(filter.would_enable("my-crate::sub", &Level::WARN));
        assert!(!filter.would_enable("my-crate::sub", &Level::INFO));
        assert!(filter.would_enable("foo@bar", &Level::DEBUG));
    }

    #[test]
    fn parses_bare_target_and_trailing_equals_as_trace() {
        let bare = parse_rust_log("p2p::sync").unwrap();
        assert_eq!(bare.default_level(), None);
        assert!(bare.would_enable("p2p::sync::push", &Level::TRACE));
        assert!(!bare.would_enable("db", &Level::ERROR));

        let trailing_eq = parse_rust_log("db=").unwrap();
        assert!(trailing_eq.would_enable("db", &Level::TRACE));
        assert!(!trailing_eq.would_enable("query", &Level::ERROR));
    }

    #[test]
    fn skips_empty_comma_segments_without_clobbering_default() {
        let trailing_comma = parse_rust_log("info,").unwrap();
        assert_eq!(trailing_comma.default_level(), Some(LevelFilter::INFO));
        assert!(trailing_comma.would_enable("db", &Level::INFO));
        assert!(!trailing_comma.would_enable("db", &Level::DEBUG));

        let mixed = parse_rust_log(",warn,,db=DEBUG,p2p=off,").unwrap();
        assert_eq!(mixed.default_level(), Some(LevelFilter::WARN));
        assert!(mixed.would_enable("db::txn", &Level::DEBUG));
        assert!(!mixed.would_enable("p2p", &Level::ERROR));
        assert!(mixed.would_enable("query", &Level::WARN));
        assert!(!mixed.would_enable("query", &Level::INFO));
    }

    #[test]
    fn duplicate_directives_use_last_value() {
        let filter = parse_rust_log("debug,info,db=error,db=debug").unwrap();
        assert_eq!(filter.default_level(), Some(LevelFilter::INFO));
        assert!(filter.would_enable("query", &Level::INFO));
        assert!(!filter.would_enable("query", &Level::DEBUG));
        assert!(filter.would_enable("db", &Level::DEBUG));
        assert!(!filter.would_enable("db", &Level::TRACE));
    }

    #[test]
    fn empty_and_comma_only_specs_disable_all_logging() {
        for spec in ["", ",", ",,,"] {
            let filter = parse_rust_log(spec).unwrap_or_else(|e| panic!("{spec:?}: {e}"));
            assert_eq!(filter.default_level(), None, "spec={spec:?}");
            assert!(!filter.would_enable("db", &Level::ERROR), "spec={spec:?}");
        }
    }

    #[test]
    fn rejects_span_and_field_directives_with_specific_error() {
        for (spec, expected_directive) in [
            ("db[span]=debug", "db[span]=debug"),
            ("warn,[span]=trace", "[span]=trace"),
            ("db[{field=1}]=info", "db[{field=1}]=info"),
        ] {
            assert_eq!(
                parse_rust_log(spec),
                Err(FilterParseError::UnsupportedSpanFilter {
                    directive: expected_directive.to_string(),
                }),
                "spec={spec:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_directives_and_untrimmed_whitespace() {
        for (spec, expected_directive) in [
            ("   ", "   "),
            (" , ", " "),
            ("info, db=debug", " db=debug"),
            ("info ", "info "),
            ("db ", "db "),
            ("db =debug", "db =debug"),
            ("db=debug ", "db=debug "),
            ("db = debug", "db = debug"),
            ("+3", "+3"),
            ("db=+3", "db=+3"),
            ("=info", "=info"),
            ("=", "="),
            ("db=bogus", "db=bogus"),
            ("db=6", "db=6"),
            ("db=debug=trace", "db=debug=trace"),
            ("info,db=bogus", "db=bogus"),
            ("!bad=info", "!bad=info"),
        ] {
            assert_eq!(
                parse_rust_log(spec),
                Err(FilterParseError::InvalidDirective {
                    directive: expected_directive.to_string(),
                }),
                "spec={spec:?}"
            );
        }
    }
}
