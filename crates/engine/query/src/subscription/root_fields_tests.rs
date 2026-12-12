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
    fragments: &FragmentMap<'document>,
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
fn repeated_dag_work_is_linear_and_single_root_is_borrowed() {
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
        assert_eq!(roots.count, 1);
        assert_eq!(roots.selections, 2 * levels + 3);
        assert_eq!(
            expanded_steps(&root(&doc).items, &fragments),
            6 * (1 << levels) - 2
        );
        let field = single_root_field(root(&doc), &fragments, levels + 1).unwrap();
        let Selection::Field(expected) = &fragments[&format!("F{levels}")].selection_set.items[0]
        else {
            panic!("expected the leaf field");
        };
        assert!(std::ptr::eq(field, expected));
    }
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
    assert!(single_root_field(root(&doc), &fragments, 3).is_ok());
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
        "parse error: subscription must have exactly one root field, found 2"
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
fn wide_roots_count_ast_nodes_without_owning_payloads() {
    let doc = document("subscription { ...F ...F } fragment F on Subscription { first: Doc { label } second: Doc { label } third: Doc { label } }");
    let roots = collect_root_fields(&root(&doc).items, &fragment_map(&doc.definitions), 1).unwrap();
    assert_eq!(roots.count, 3);
    assert_eq!(roots.selections, 5);
    assert_eq!(roots.first.unwrap().alias.as_deref(), Some("first"));
}

#[test]
fn repeated_collection_root_validates_and_scopes_like_a_direct_root() {
    use crate::subscription::{subscription_to_scoped_query, validate_subscription};

    let direct =
        subscription_to_scoped_query("subscription { Doc { label } }", "bae-1", "cid-1", None)
            .unwrap();
    for query in [
        "subscription { ...F ...F } fragment F on Subscription { Doc { label } }",
        "subscription { ...F ... on Subscription { ...F } } fragment F on Subscription { Doc { label } }",
    ] {
        validate_subscription(query, None).unwrap();
        let scoped = subscription_to_scoped_query(query, "bae-1", "cid-1", None).unwrap();
        assert_eq!(scoped.split_once("fragment").unwrap().0.trim(), direct.trim());
    }
}
