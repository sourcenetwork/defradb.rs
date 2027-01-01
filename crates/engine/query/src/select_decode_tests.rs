use super::select_from_go_json;
use crate::select_to_go_json;

/// `source` survives being stored and read back: reading the stored select
/// and storing it again gives the same bytes.
fn round_trips(source: &str) {
    let wrapped = format!("query {{ {source} }}");
    let parsed = crate::parse_query_with_limits(&wrapped, None, crate::QueryLimits::default())
        .unwrap()
        .remove(0);
    let stored = schema::query_select_json_bytes(&select_to_go_json(&parsed)).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&stored).unwrap();
    let read = select_from_go_json(&json).unwrap();
    let again = schema::query_select_json_bytes(&select_to_go_json(&read)).unwrap();
    assert_eq!(
        String::from_utf8(again).unwrap(),
        String::from_utf8(stored).unwrap(),
        "{source}"
    );
}

#[test]
fn every_clause_round_trips() {
    for source in [
        "User { name }",
        "User(order: {age: ASC}, limit: 2, offset: 1) { n: name age }",
        "Book(order: [{author: {name: DESC}}, {title: ASC}]) { title }",
        "Book(groupBy: [genre]) { genre GROUP { title } }",
        r#"User(filter: {name: {_eq: "Ann"}}) { name }"#,
        "Author { name total: SUM(books: {field: price, filter: {rating: {_gt: 3}}, order: {rating: DESC}, limit: 2, offset: 1}) }",
        "Author { COUNT(books: {}) books(order: {rating: ASC}, limit: 1) { title tagCount: COUNT(tags: {}) } }",
        "Book { MIN(tags: {order: ASC, limit: 1}) }",
        "User(docID: [\"bae-1\"]) { name _version { cid } }",
    ] {
        round_trips(source);
    }
}

#[test]
fn a_go_target_with_an_empty_child_name_names_no_field() {
    let json = serde_json::json!({
        "Name": "COUNT",
        "Alias": null,
        "Targets": [{"HostName": "books", "ChildName": ""}],
    });
    let aggregate = super::aggregate_from_json(&json).unwrap();
    assert_eq!(aggregate.targets[0].field_name, None);
}
