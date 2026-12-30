//! Go duration strings (`time.ParseDuration`), as Go's C API takes them.

/// The nanoseconds a Go duration string such as `"1h30m"` or `"2.5s"` names.
pub(crate) fn parse_go_duration(input: &str) -> Result<i64, String> {
    defra_core::duration::parse_go_duration(input).map_err(|error| format!("{error} \"{input}\""))
}

#[cfg(test)]
mod tests {
    use super::parse_go_duration;

    #[test]
    #[mantra_macros::req_test("defra.p2p.sync_duration")]
    fn parses_go_durations() {
        assert_eq!(parse_go_duration("0"), Ok(0));
        assert_eq!(parse_go_duration("30s"), Ok(30_000_000_000));
        assert_eq!(parse_go_duration("1h30m"), Ok(5_400_000_000_000));
        assert_eq!(parse_go_duration("2.5ms"), Ok(2_500_000));
        assert_eq!(parse_go_duration("-1s"), Ok(-1_000_000_000));
    }

    #[test]
    #[mantra_macros::req_test("defra.p2p.sync_duration")]
    fn truncates_each_component_to_whole_nanoseconds_before_adding() {
        assert_eq!(parse_go_duration("0.6ns0.6ns"), Ok(0));
        assert_eq!(parse_go_duration("1.0006us2.0006us"), Ok(3_000));
        assert_eq!(parse_go_duration("-1.9ns2.9ns"), Ok(-3));
    }

    #[test]
    #[mantra_macros::req_test("defra.p2p.sync_duration")]
    fn preserves_exact_nanoseconds_across_the_signed_duration_range() {
        assert_eq!(
            parse_go_duration("9007199254740993ns"),
            Ok(9_007_199_254_740_993)
        );
        assert_eq!(parse_go_duration("9223372036854775807ns"), Ok(i64::MAX));
        assert_eq!(parse_go_duration("-9223372036854775808ns"), Ok(i64::MIN));
        for input in [
            "9223372036854775808ns",
            "-9223372036854775809ns",
            "9223372036854775807ns1ns",
            "-9223372036854775808ns1ns",
        ] {
            assert!(parse_go_duration(input).is_err(), "{input} must overflow");
        }
    }

    #[test]
    fn rejects_what_go_rejects() {
        for input in ["", "30", "s", "1x", "1.2.3s"] {
            assert!(
                parse_go_duration(input).is_err(),
                "{input:?} must not parse"
            );
        }
    }
}
