use graphql_parser::query::{Definition, OperationDefinition, Selection};

use super::{collect_root_fields, single_root_field};
use crate::subscription::{fragment_map, FragmentMap};

fn document(query: &str) -> graphql_parser::query::Document<'static, String> {
    graphql_parser::parse_query::<String>(query)
        .unwrap()
        .into_static()
}

fn root<'document>(
    document: &'document graphql_parser::query::Document<'static, String>,
) -> &'document graphql_parser::query::SelectionSet<'static, String> {
    let Definition::Operation(OperationDefinition::Subscription(subscription)) =
        &document.definitions[0]
    else {
        panic!("expected a subscription");
    };
    &subscription.selection_set
}

fn expanded_steps<'document>(
    items: &'document [Selection<'static, String>],
    fragments: &FragmentMap<'document, 'static>,
) -> usize {
    let mut pending = vec![items.iter()];
    let mut steps = 0;
    while let Some(items) = pending.last_mut() {
        match items.next() {
            None => {
                pending.pop();
            }
            Some(item) => {
                steps += 1;
                match item {
                    Selection::Field(_) => {}
                    Selection::InlineFragment(inline) => {
                        pending.push(inline.selection_set.items.iter())
                    }
                    Selection::FragmentSpread(spread) => {
                        pending.push(fragments[&spread.fragment_name].selection_set.items.iter())
                    }
                }
            }
        }
    }
    steps
}

#[test]
fn repeated_dag_work_is_linear_and_every_repeat_counts() {
    for levels in [1, 4, 8] {
        let mut query = "subscription { ...F0 ...F0 }".to_owned();
        for level in 0..levels {
            query.push_str(&format!(
                " fragment F{level} on Subscription {{ ...F{} ...F{} }}",
                level + 1,
                level + 1,
            ));
        }
        query.push_str(&format!(
            " fragment F{levels} on Subscription {{ Doc {{ label }} }}"
        ));
        let doc = document(&query);
        let fragments = fragment_map(&doc.definitions);
        let roots = collect_root_fields(&root(&doc).items, &fragments, levels + 1).unwrap();
        assert_eq!(roots.count, 2 << levels);
        assert_eq!(roots.selections, 2 * levels + 3);
        assert_eq!(
            expanded_steps(&root(&doc).items, &fragments),
            6 * (1 << levels) - 2
        );
        assert_eq!(
            single_root_field(root(&doc), &fragments, levels + 1)
                .unwrap_err()
                .to_string(),
            "parse error: subscription must have exactly one root field"
        );
    }
}

#[test]
fn a_single_root_is_borrowed_from_the_document() {
    let doc = document("subscription { ...F } fragment F on Subscription { Doc { label } }");
    let fragments = fragment_map(&doc.definitions);
    let field = single_root_field(root(&doc), &fragments, 1).unwrap();
    let Selection::Field(expected) = &fragments["F"].selection_set.items[0] else {
        panic!("expected the root field");
    };
    assert!(std::ptr::eq(field, expected));
}

#[test]
fn a_root_count_past_the_word_size_saturates_instead_of_wrapping() {
    let mut query = "subscription { ...F0 ...F0 }".to_owned();
    for level in 0..70 {
        query.push_str(&format!(
            " fragment F{level} on Subscription {{ ...F{} ...F{} }}",
            level + 1,
            level + 1,
        ));
    }
    query.push_str(" fragment F70 on Subscription { Doc { label } }");
    let doc = document(&query);
    let fragments = fragment_map(&doc.definitions);
    let roots = collect_root_fields(&root(&doc).items, &fragments, 100).unwrap();
    assert_eq!(roots.count, usize::MAX);
}

#[test]
fn shallow_first_cache_checks_the_longest_suffix_on_a_deeper_path() {
    let doc = document("subscription { ...Shared ...Outer } fragment Shared on Subscription { ...Leaf } fragment Leaf on Subscription { Doc { label } } fragment Outer on Subscription { ...Shared }");
    let fragments = fragment_map(&doc.definitions);
    let error = single_root_field(root(&doc), &fragments, 2).unwrap_err();
    assert_eq!(
        error.to_string(),
        crate::query_parse::fragment_nesting_error(2).to_string()
    );
    assert_eq!(
        single_root_field(root(&doc), &fragments, 3)
            .unwrap_err()
            .to_string(),
        "parse error: subscription must have exactly one root field"
    );
}

#[test]
fn first_walk_error_precedes_root_count_even_after_a_cache_hit() {
    for (tail, expected) in [
        ("...Missing", "Unknown fragment \"Missing\"."),
        ("...Cycle", "circular fragment reference detected: 'Cycle'"),
    ] {
        let doc = document(&format!("subscription {{ ...Fields ...Fields {tail} }} fragment Fields on Subscription {{ Doc {{ label }} Other {{ label }} }} fragment Cycle on Subscription {{ ...Cycle }}"));
        let fragments = fragment_map(&doc.definitions);
        let error = single_root_field(root(&doc), &fragments, 8).unwrap_err();
        assert_eq!(error.to_string(), format!("parse error: {expected}"));
    }
    let doc = document("subscription { ...Fields ...Fields } fragment Fields on Subscription { Doc { label } Other { label } }");
    let fragments = fragment_map(&doc.definitions);
    assert_eq!(
        single_root_field(root(&doc), &fragments, 1)
            .unwrap_err()
            .to_string(),
        "parse error: subscription must have exactly one root field"
    );
}

#[test]
fn zero_budget_allows_inline_but_not_named_spreads_and_ignores_nested_depth() {
    for query in [
        "subscription { ... on Subscription { Doc { label } } }",
        "subscription { Doc { ...A } } fragment A on Doc { ...B } fragment B on Doc { label }",
    ] {
        let doc = document(query);
        assert!(single_root_field(root(&doc), &fragment_map(&doc.definitions), 0).is_ok());
    }
    let doc = document("subscription { ...A } fragment A on Subscription { Doc { label } }");
    assert_eq!(
        single_root_field(root(&doc), &fragment_map(&doc.definitions), 0)
            .unwrap_err()
            .to_string(),
        crate::query_parse::fragment_nesting_error(0).to_string()
    );
}

#[test]
fn wide_roots_count_every_spread_without_owning_payloads() {
    let doc = document("subscription { ...F ...F } fragment F on Subscription { first: Doc { label } second: Doc { label } third: Doc { label } }");
    let roots = collect_root_fields(&root(&doc).items, &fragment_map(&doc.definitions), 1).unwrap();
    assert_eq!(roots.count, 6);
    assert_eq!(roots.selections, 5);
    assert_eq!(roots.first.unwrap().alias.as_deref(), Some("first"));
}

#[test]
fn a_collection_root_through_one_spread_scopes_like_a_direct_root_and_a_repeat_is_refused() {
    use crate::subscription::{subscription_to_scoped_query, validate_subscription};

    let direct = subscription_to_scoped_query(
        "subscription { Doc { label } }",
        "bae-1",
        Some("cid-1"),
        None,
    )
    .unwrap();
    for query in [
        "subscription { ...F } fragment F on Subscription { Doc { label } }",
        "subscription { ... on Subscription { ...F } } fragment F on Subscription { Doc { label } }",
    ] {
        validate_subscription(query, None).unwrap();
        let scoped = subscription_to_scoped_query(query, "bae-1", Some("cid-1"), None).unwrap();
        assert_eq!(scoped.split_once("fragment").unwrap().0.trim(), direct.trim());
    }
    for query in [
        "subscription { ...F ...F } fragment F on Subscription { Doc { label } }",
        "subscription { ...F ... on Subscription { ...F } } fragment F on Subscription { Doc { label } }",
    ] {
        let error = validate_subscription(query, None).unwrap_err().to_string();
        assert_eq!(
            error,
            "parse error: subscription must have exactly one root field",
            "for: {query}"
        );
    }
}

#[test]
fn an_unsupported_field_among_several_roots_is_refused_before_the_count() {
    use crate::subscription::validate_subscription;

    for (query, field) in [
        ("subscription { _join { label } Other { label } }", "_join"),
        (
            "subscription { Other { label } SIMILARITY { label } }",
            "SIMILARITY",
        ),
        ("subscription { COUNT(Doc: {}) Other { label } }", "COUNT"),
        (
            "subscription { ...F ...F } fragment F on Subscription { _join { label } }",
            "_join",
        ),
        (
            "query Read { Doc { label } } subscription Watch { COUNT(Doc: {}) }",
            "COUNT",
        ),
    ] {
        assert_eq!(
            validate_subscription(query, None).unwrap_err().to_string(),
            format!("Cannot query field \"{field}\" on type \"Subscription\"."),
            "for: {query}"
        );
    }
    assert_eq!(
        validate_subscription("subscription { Doc { label } Other { label } }", None)
            .unwrap_err()
            .to_string(),
        "parse error: subscription must have exactly one root field"
    );
}

#[test]
fn every_subscription_is_checked_before_one_is_selected() {
    use crate::subscription::validate_subscription;

    let query = "subscription Watch { Doc { label } } subscription Bad { COUNT(Doc: {}) }";
    for operation_name in [Some("Watch"), Some("Bad"), None] {
        assert_eq!(
            validate_subscription(query, operation_name)
                .unwrap_err()
                .to_string(),
            "Cannot query field \"COUNT\" on type \"Subscription\".",
            "for operation {operation_name:?}"
        );
    }
}

#[test]
fn an_introspection_or_export_shortcut_does_not_skip_the_root_refusal() {
    for (query, operation_name) in [
        (
            "query Health { __typename } subscription Watch { COUNT(Doc: {}) }",
            "Watch",
        ),
        (
            "query Health { __schema { queryType { name } } } subscription Watch { _join { label } }",
            "Watch",
        ),
        (
            "query Q { Doc { label @export(as: \"label\") } } subscription Watch { COUNT(Doc: {}) }",
            "Q",
        ),
    ] {
        let error = crate::parse_request_with_limits(
            query,
            None,
            Some(operation_name),
            crate::QueryLimits::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("Cannot query field") && error.ends_with("on type \"Subscription\"."),
            "for {query}: {error}"
        );
    }
}
