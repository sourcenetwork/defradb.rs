//! A view's scope from its query's shape and its lens, read from the view
//! definition alone: no test here holds a source collection, as a view-only
//! peer holds none (`defra.view.grouping.query_scope`,
//! `defra.view.grouping.combined`).

use futures::executor::block_on;
use lens::{SharedState, UnsupportedTransformStore};
use serde_json::{json, Value};
use views::grouping::{combine, query_scope, scope_of, QueryScope, QueryShape, ViewScope};

/// The select a view over `source` stores in its definition, as `AddView`
/// writes it: parsed with no schema, then encoded as Go's `request.Select`.
fn stored(source: &str) -> Value {
    let wrapped = format!("query {{ {source} }}");
    let select = query::parse_query_with_limits(&wrapped, None, query::QueryLimits::default())
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let bytes = schema::query_select_json_bytes(&query::select_to_go_json(&select)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn scope(source: &str) -> QueryScope {
    query_scope(&stored(source)).unwrap()
}

#[test]
fn one_collection_is_single() {
    assert_eq!(scope("User { name age }"), QueryScope::Single);
}

#[test]
fn a_root_filter_on_own_fields_is_single() {
    assert_eq!(
        scope("User(filter: {age: {_gt: 30}}) { name }"),
        QueryScope::Single
    );
    assert_eq!(
        scope(r#"User(filter: {_or: [{age: {_gt: 30}}, {_not: {name: {_eq: "Bob"}}}]}) { name }"#),
        QueryScope::Single
    );
    assert_eq!(
        scope(r#"User(filter: {name: {_in: ["Ann", "Bob"]}}) { name }"#),
        QueryScope::Single
    );
}

#[test]
fn the_documents_own_history_is_single() {
    assert_eq!(scope("User { name _version { cid } }"), QueryScope::Single);
}

#[test]
fn relations_without_aggregates_are_grouped_by_root() {
    assert_eq!(scope("Author { name books { title } }"), QueryScope::Root);
    assert_eq!(
        scope("Book { title author { name } publisher { name } }"),
        QueryScope::Root
    );
}

#[test]
fn shinzo_log_follows_a_relation_so_is_grouped_by_root() {
    let log =
        "Log { address topics data transactionHash blockNumber transaction { hash from to } }";
    assert_eq!(scope(log), QueryScope::Root);
    assert!(
        !block_on(scope_of(&stored(log), None, &UnsupportedTransformStore))
            .unwrap()
            .is_single()
    );
}

#[test]
fn a_root_filter_through_a_relation_is_grouped_by_root() {
    assert_eq!(
        scope(r#"Book(filter: {author: {name: {_eq: "Ann"}}}) { title }"#),
        QueryScope::Root
    );
    assert_eq!(
        scope(r#"Book(filter: {_and: [{author: {_docID: {_eq: "x"}}}]}) { title }"#),
        QueryScope::Root
    );
}

/// The side of a relation that does not store the link reads its ID from the
/// related document, and the query does not say which side it is on.
#[test]
fn a_relations_id_is_grouped_by_root() {
    for source in [
        "Book { title _publisherID }",
        "Book { title publisher: _publisherID }",
        r#"Book(filter: {_publisherID: {_eq: "x"}}) { title }"#,
        r#"Book(filter: {_or: [{title: {_eq: "a"}}, {_not: {_publisherID: {_eq: null}}}]}) { title }"#,
    ] {
        assert_eq!(scope(source), QueryScope::Root, "{source}");
    }
}

#[test]
fn the_documents_own_id_is_single() {
    for source in [
        "Book { _docID title }",
        r#"Book(filter: {_docID: {_eq: "x"}}) { title }"#,
    ] {
        assert_eq!(scope(source), QueryScope::Single, "{source}");
    }
}

/// A JSON path is written as a relation's field is, and an inline array is
/// aggregated as a relation is, so each is taken as the relation.
#[test]
fn what_may_be_a_relation_is_taken_as_one() {
    assert_eq!(
        scope(r#"Log(filter: {data: {topic: {_eq: "x"}}}) { address }"#),
        QueryScope::Root
    );
    assert_eq!(scope("Book { title COUNT(tags: {}) }"), QueryScope::Host);
    assert_eq!(
        scope(r#"Log(filter: {topics: {_any: {_eq: "x"}}}) { address }"#),
        QueryScope::Single
    );
}

#[test]
fn a_relation_filter_inside_a_selection_is_grouped_by_root() {
    assert_eq!(
        scope("Author { name books(filter: {published: {_eq: true}}) { title } }"),
        QueryScope::Root
    );
}

#[test]
fn aggregates_on_one_selection_are_grouped_by_their_host() {
    assert_eq!(scope("Author { name COUNT(books: {}) }"), QueryScope::Host);
    assert_eq!(
        scope("Author { COUNT(books: {}) SUM(books: {field: rating}) }"),
        QueryScope::Host
    );
    assert_eq!(
        scope("Book { title author { COUNT(books: {}) } }"),
        QueryScope::Host
    );
    assert_eq!(
        scope("Author { name books { title } COUNT(books: {}) }"),
        QueryScope::Host
    );
}

#[test]
fn aggregates_on_several_selections_are_grouped_by_the_tuple() {
    assert_eq!(
        scope("Book { author { COUNT(books: {}) } publisher { COUNT(books: {}) } }"),
        QueryScope::HostTuple { hosts: 2 }
    );
    assert_eq!(
        scope("Book { COUNT(reviews: {}) author { COUNT(books: {}) } publisher { COUNT(books: {}) } }"),
        QueryScope::HostTuple { hosts: 3 }
    );
}

#[test]
fn limit_and_offset_are_all() {
    assert_eq!(scope("User(limit: 10) { name }"), QueryScope::All);
    assert_eq!(scope("User(offset: 2) { name }"), QueryScope::All);
    assert_eq!(
        scope("Author(limit: 1) { name COUNT(books: {}) }"),
        QueryScope::All
    );
}

#[test]
fn a_nested_limit_is_not_the_view_querys() {
    assert_eq!(
        scope("Author { name books(limit: 2) { title } }"),
        QueryScope::Root
    );
}

#[test]
fn a_top_level_aggregate_over_the_collection_is_all() {
    assert_eq!(scope("COUNT(User: {})"), QueryScope::All);
}

/// A Go `request.Select` with `OrderBy` and `GroupBy` as Go writes them.
fn go_select(order_by: Value, group_by: Value, fields: Value) -> Value {
    json!({
        "Name": "User",
        "Alias": null,
        "Fields": fields,
        "Limit": null,
        "Offset": null,
        "OrderBy": order_by,
        "Filter": null,
        "DocIDs": null,
        "CIDs": null,
        "GroupBy": group_by,
        "ShowDeleted": false,
        "IsEncrypted": false,
    })
}

#[test]
fn order_is_all_and_group_by_is_grouped_by_its_values() {
    let name = json!([{"Name": "name", "Alias": null}]);
    let order = json!({"Conditions": [{"Fields": ["name"], "Direction": "ASC"}]});
    let group = json!({"Fields": ["age"]});
    let grouped = json!([
        {"Name": "age", "Alias": null},
        {"Name": "COUNT", "Alias": null, "Targets": [{"HostName": "GROUP", "ChildName": null}]},
        {"Name": "GROUP", "Alias": null, "Fields": [{"Name": "name", "Alias": null}]},
    ]);
    let scope = |select: Value| query_scope(&select).unwrap();
    assert_eq!(
        scope(go_select(order.clone(), Value::Null, name)),
        QueryScope::All
    );
    assert_eq!(
        scope(go_select(Value::Null, group.clone(), grouped.clone())),
        QueryScope::GroupBy
    );
    assert_eq!(scope(go_select(order, group, grouped)), QueryScope::All);
}

/// `AddView` stores `order` and `groupBy`, so a view added with them derives
/// its scope from them (`defra.view.stored_query`).
#[test]
fn a_stored_order_or_group_by_decides_the_scope() {
    assert_eq!(scope("User(order: {name: ASC}) { name }"), QueryScope::All);
    assert_eq!(
        scope("User(groupBy: [age]) { age COUNT(GROUP: {}) GROUP { name } }"),
        QueryScope::GroupBy
    );
    assert_eq!(
        scope("Author { name books(order: {title: ASC}, limit: 1) { title } }"),
        QueryScope::Root
    );
}

#[test]
fn the_first_row_that_applies_wins() {
    let shape = |relations, hosts, group_by, whole| QueryShape {
        relations,
        hosts,
        group_by,
        whole,
    };
    assert_eq!(shape(true, 2, true, true).scope(), QueryScope::All);
    assert_eq!(shape(true, 2, true, false).scope(), QueryScope::GroupBy);
    assert_eq!(
        shape(true, 2, false, false).scope(),
        QueryScope::HostTuple { hosts: 2 }
    );
    assert_eq!(shape(true, 1, false, false).scope(), QueryScope::Host);
    assert_eq!(shape(false, 1, false, false).scope(), QueryScope::Host);
    assert_eq!(shape(true, 0, false, false).scope(), QueryScope::Root);
    assert_eq!(shape(false, 0, false, false).scope(), QueryScope::Single);
}

#[test]
fn a_select_without_fields_is_refused() {
    assert!(query_scope(&json!({"Name": "User"})).is_err());
}

const QUERIES: [QueryScope; 6] = [
    QueryScope::Single,
    QueryScope::Root,
    QueryScope::Host,
    QueryScope::HostTuple { hosts: 2 },
    QueryScope::GroupBy,
    QueryScope::All,
];

#[test]
fn all_from_either_stage_and_only_then() {
    for query in QUERIES {
        for lens in [SharedState::All, SharedState::Single, SharedState::Fn] {
            let all = query == QueryScope::All || lens == SharedState::All;
            assert_eq!(
                combine(query, lens) == ViewScope::All,
                all,
                "{query:?} {lens:?}"
            );
        }
    }
}

#[test]
fn a_single_lens_keeps_the_querys_key_and_fn_groups_by_the_lens() {
    let single = |query| combine(query, SharedState::Single);
    assert_eq!(single(QueryScope::Single), ViewScope::Source);
    assert_eq!(single(QueryScope::Root), ViewScope::Root);
    assert_eq!(single(QueryScope::Host), ViewScope::Host);
    assert_eq!(
        single(QueryScope::HostTuple { hosts: 2 }),
        ViewScope::HostTuple { hosts: 2 }
    );
    assert_eq!(single(QueryScope::GroupBy), ViewScope::GroupBy);
    for query in &QUERIES[..5] {
        assert_eq!(combine(*query, SharedState::Fn), ViewScope::LensFn);
    }
}

#[test]
fn no_lens_is_a_single_lens() {
    let read = |source: &str| block_on(scope_of(&stored(source), None, &UnsupportedTransformStore));
    assert_eq!(read("User { name }").unwrap(), ViewScope::Source);
    assert!(read("User { name }").unwrap().is_single());
    assert_eq!(
        read("Author { name books { title } }").unwrap(),
        ViewScope::Root
    );
    assert_eq!(read("User(limit: 1) { name }").unwrap(), ViewScope::All);
}

#[test]
fn a_lens_this_node_does_not_hold_is_an_error() {
    let read = block_on(scope_of(
        &stored("User { name }"),
        Some("bafy-missing"),
        &UnsupportedTransformStore,
    ));
    assert!(matches!(read, Err(views::Error::LensScope(_))));
}
