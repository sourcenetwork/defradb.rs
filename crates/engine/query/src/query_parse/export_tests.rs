use crate::limits::QueryLimits;
use crate::query_parse::{parse_request_with_limits, ParsedOperation};

fn parse(query: &str) -> crate::Result<ParsedOperation> {
    parse_request_with_limits(query, None, None, QueryLimits::default())
}

fn nested_conditional_spreads(depth: usize) -> String {
    let mut query = "mutation { ...F0 @skip(if: false) }\n".to_string();
    for level in 0..depth {
        query.push_str(&format!(
            "fragment F{level} on Mutation {{ ...F{} @skip(if: false) ...F{} @skip(if: false) }}\n",
            level + 1,
            level + 1
        ));
    }
    query.push_str(&format!(
        "fragment F{depth} on Query {{ Book {{ title @export(as: \"t\") }} }}"
    ));
    query
}

#[test]
fn conditional_spread_chain_fails_at_the_first_repeat() {
    let depth = 20;
    let query = nested_conditional_spreads(depth);
    for _ in 0..3 {
        let error = parse(&query).unwrap_err().to_string();
        assert!(
            error.contains(&format!("fragment \"F{}\"", depth - 1)),
            "{error}"
        );
    }
}

#[test]
fn only_skip_and_include_make_a_spread_conditional() {
    let query = r#"mutation {
        ...Write @custom
        ...Write
        add_Book(input: {title: "a"}) { title @export(as: "t") }
    }
    fragment Write on Mutation { add_Book(input: {title: "b"}) { title } }"#;

    assert!(matches!(parse(query), Ok(ParsedOperation::Export(_))));
}

#[test]
fn a_spread_excluded_by_its_type_is_not_repeated() {
    let query = r#"mutation {
        ...Wrong @skip(if: true)
        ...Wrong
        add_Book(input: {title: "a"}) { title @export(as: "t") }
    }
    fragment Wrong on Query { Book { title } }"#;

    assert!(matches!(parse(query), Ok(ParsedOperation::Export(_))));
}

#[test]
fn a_collection_named_earliest_is_its_own_root_target() {
    let targets = |query: &str| match parse(query) {
        Ok(ParsedOperation::Export(plan)) => plan
            .root_targets()
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        other => panic!("not an export: {other:?}"),
    };
    let own =
        targets(r#"query { EARLIEST(filter: {title: {_eq: "a"}}) { title @export(as: "t") } }"#);
    assert_eq!(own, vec![Some("EARLIEST".to_string())]);
    let calculated =
        targets(r#"query { Book { title @export(as: "t") } EARLIEST(Item: {field: at}) }"#);
    assert_eq!(
        calculated,
        vec![Some("Book".to_string()), Some("Item".to_string())]
    );
}
