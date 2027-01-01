use crate::limits::QueryLimits;

use super::{parse_request_with_limits, ParsedOperation};

fn limits(max_query_depth: usize, max_query_width: usize, max_filter_depth: usize) -> QueryLimits {
    QueryLimits {
        max_query_depth,
        max_query_width,
        max_filter_depth,
        ..QueryLimits::default()
    }
}

#[test]
fn custom_query_depth_limit_rejects_deep_selects() {
    let result = parse_request_with_limits(
        "{ Users { name posts { title } } }",
        None,
        None,
        limits(1, 100, 50),
    );

    assert!(result
        .unwrap_err()
        .to_string()
        .contains("query exceeds maximum nesting depth of 1"));
}

#[test]
fn custom_query_width_limit_rejects_wide_selects() {
    let result = parse_request_with_limits(
        "{ Users { name age active } }",
        None,
        None,
        limits(20, 2, 50),
    );

    assert!(result
        .unwrap_err()
        .to_string()
        .contains("query exceeds maximum field width of 2 at depth 1"));
}

#[test]
fn the_members_of_a_blob_count_as_a_level() {
    let query = "{ Recording { audio { a: bytes(offset: 0) b: bytes(offset: 1) size } } }";
    let refused = |limits| {
        parse_request_with_limits(query, None, None, limits)
            .unwrap_err()
            .to_string()
    };

    assert!(refused(limits(20, 2, 50)).contains("maximum field width of 2 at depth 2"));
    assert!(refused(limits(1, 100, 50)).contains("maximum nesting depth of 1"));
    assert!(parse_request_with_limits(query, None, None, limits(2, 3, 50)).is_ok());
}

#[test]
fn custom_filter_depth_limit_rejects_nested_filters() {
    let result = parse_request_with_limits(
        r#"{ Users(filter: {_and: [{_and: [{name: {_eq: "Alice"}}]}]}) { name } }"#,
        None,
        None,
        limits(20, 100, 1),
    );

    assert!(result
        .unwrap_err()
        .to_string()
        .contains("filter exceeds maximum nesting depth of 1"));
}

#[test]
fn zero_query_limits_disable_shape_checks() {
    let parsed = parse_request_with_limits(
        "{ Users { name age posts { title body } } }",
        None,
        None,
        limits(0, 0, 50),
    )
    .unwrap();

    assert!(matches!(parsed, ParsedOperation::Query { .. }));
}

#[test]
fn a_configured_blob_response_cap_reaches_the_blob_selection() {
    let parsed = parse_request_with_limits(
        "{ Recording { audio { hash bytes } } }",
        None,
        None,
        QueryLimits {
            max_blob_response_bytes: 4096,
            ..QueryLimits::default()
        },
    )
    .unwrap();

    let ParsedOperation::Query { selects, .. } = parsed else {
        panic!("expected a query");
    };
    let audio = selects[0]
        .fields
        .iter()
        .find_map(|requestable| match requestable {
            crate::mapper::Requestable::Blob(blob) => Some(blob),
            _ => None,
        })
        .expect("audio is a Blob selection");
    assert_eq!(audio.cap, 4096);
}

#[test]
fn a_blob_locality_question_parses_on_its_own() {
    let parsed = crate::parse_request("{ Recording { audio { local } } }").unwrap();

    let ParsedOperation::Query { selects, .. } = parsed else {
        panic!("expected a query");
    };
    let audio = selects[0]
        .fields
        .iter()
        .find_map(|requestable| match requestable {
            crate::mapper::Requestable::Blob(blob) => Some(blob),
            _ => None,
        })
        .expect("audio is a Blob selection");
    assert!(audio.local);
    assert!(!audio.hash && !audio.size && !audio.bytes && audio.slice.is_none());
}

#[test]
fn no_text_asks_for_a_handle() {
    // `handle` is no member of a Blob selection: the field becomes a nested
    // select, which the schema then refuses.
    if let Ok(parsed) = crate::parse_request("{ Recording { audio { handle } } }") {
        let ParsedOperation::Query { selects, .. } = parsed else {
            panic!("expected a query");
        };
        let blob = selects[0]
            .fields
            .iter()
            .find_map(|requestable| match requestable {
                crate::mapper::Requestable::Blob(blob) => Some(blob),
                _ => None,
            });
        assert!(blob.is_none(), "text asked for a handle: {blob:?}");
    }

    let parsed = crate::parse_request("{ Recording { audio { hash } } }").unwrap();
    let ParsedOperation::Query { selects, .. } = parsed else {
        panic!("expected a query");
    };
    let audio = selects[0]
        .fields
        .iter()
        .find_map(|requestable| match requestable {
            crate::mapper::Requestable::Blob(blob) => Some(blob),
            _ => None,
        })
        .expect("audio is a Blob selection");
    assert!(!audio.handle);
}
